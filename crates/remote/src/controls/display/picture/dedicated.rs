// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Fixed previews follow Nota ea4778c2 DeviceDisplays and Widgets.

use std::f64::consts::TAU;

use super::{BOTTOM, Dots, MID, TOP, WIDTH, adsr, curve, frequency, line, log_frequency, row};
use crate::controls::DisplayDevice;
use crate::controls::display::text;

#[derive(Clone, PartialEq)]
pub(in crate::controls) enum Dedicated {
    Shaper {
        drive: f64,
        bias: f64,
        phase: f64,
        track_level: f64,
    },
    Bars {
        values: [Option<f64>; 8],
        labels: &'static [&'static str],
    },
    Stereo {
        balance: f64,
        width: f64,
        mono: Option<f64>,
    },
    Notches {
        center: f64,
        rate: f64,
        depth: f64,
        stages: usize,
        feedback: f64,
    },
    Crush {
        levels: f64,
        hold: usize,
        drive: f64,
    },
    Limit {
        ceiling: f64,
        gain: f64,
    },
    Gate {
        threshold: f64,
        floor: f64,
    },
    Levels {
        target: f64,
        ceiling: f64,
    },
    Tilt(f64),
    Strata(f64),
    Repeat {
        offset: usize,
        gate: usize,
        grid: f64,
        decay: f64,
        chance: f64,
    },
    Pattern {
        depth: f64,
        complexity: f64,
        swing: f64,
    },
    Shift(f64),
    Feedback {
        time: f64,
        feedback: f64,
    },
    AttackRelease {
        attack: f64,
        release: f64,
    },
    Crossover {
        edges: [f64; 2],
        gains: [f64; 3],
    },
    Vocoder {
        formant: f64,
        tilt: f64,
    },
    BandCenters {
        count: usize,
        low: f64,
        high: f64,
    },
    Color {
        mask: u16,
        low: f64,
        high: f64,
        amount: f64,
        width: usize,
        shift: Option<f64>,
    },
    Fusion {
        crossfade: f64,
        morph: f64,
    },
    FusionShape {
        transient: f64,
        ring: f64,
        bleed: f64,
    },
    Arp {
        octaves: usize,
        gate: f64,
        swing: f64,
    },
    Length {
        gate: f64,
        percent: f64,
        random: f64,
        velocity: f64,
        key: f64,
    },
    Velocity {
        mode: u8,
        drive: f64,
        fixed: f64,
        low: f64,
        high: f64,
        random: f64,
    },
    Random {
        chance: f64,
        range: f64,
        skip: f64,
    },
    PitchCorrection {
        amount: f64,
        speed: f64,
        human: f64,
    },
    Vector {
        x: f64,
        y: f64,
        levels: [f64; 4],
        labels: &'static [&'static str],
    },
    Grains {
        position: f64,
        spray: f64,
        size: f64,
        density: f64,
        scan: f64,
    },
    Pendulum {
        count: usize,
        spread: f64,
        motion: f64,
    },
    Rings {
        decay: f64,
        bright: f64,
        inharmonicity: f64,
    },
    Tine {
        decay: f64,
        bright: f64,
        hardness: f64,
        tremolo: f64,
        rate: f64,
    },
    Wavetables {
        positions: [f64; 2],
        envelope: [f64; 4],
    },
    Sample {
        region: [f64; 2],
        loop_region: [f64; 2],
    },
    Decays([f64; 8]),
    Operator {
        algorithm: usize,
        cutoff: f64,
        feedback: f64,
        depth: f64,
    },
    TwoEnvelopes([[f64; 4]; 2]),
    EnvelopeLfos {
        envelope: [f64; 4],
        lfos: [[f64; 3]; 2],
    },
    FilterEnvelope {
        cutoff: f64,
        resonance: f64,
        envelope: [f64; 4],
    },
    WaveEnvelope {
        shape: f64,
        envelope: [f64; 4],
    },
    MixerEnvelope {
        levels: [f64; 4],
        envelope: [f64; 4],
        envelope_first: bool,
    },
    ModulatedTaps {
        rate: f64,
        depth: f64,
        time: f64,
        feedback: f64,
        mix: f64,
    },
    Reflections {
        amount: f64,
        diffusion: f64,
        rate: f64,
        depth: f64,
    },
    Swing {
        swing: f64,
        humanize: f64,
        accent: f64,
    },
}

impl Dedicated {
    pub(super) fn for_device(
        kind: DisplayDevice,
        page: usize,
        n: impl Fn(&str, f64) -> f64,
        raw: impl Fn(&str, f64) -> f64,
        time: f64,
        track_level: f64,
    ) -> Option<Self> {
        use DisplayDevice::{Audio, Instrument, Midi};

        let p = |name| n(name, 0.0);
        let bi = |name| n(name, 0.5) * 2.0 - 1.0;
        let bars = |names: &[&str], labels| Self::Bars {
            values: std::array::from_fn(|i| {
                names.get(i).and_then(|name| {
                    let value = n(name, f64::NAN);
                    value.is_finite().then_some(value)
                })
            }),
            labels,
        };
        let stereo = |pan, width, mono| Self::Stereo {
            balance: pan,
            width,
            mono,
        };
        let rings = |decay, bright, inharmonicity| Self::Rings {
            decay: n(decay, 0.5),
            bright: n(bright, 0.5),
            inharmonicity: p(inharmonicity),
        };
        let envelope = |names: [&str; 4]| {
            [
                n(names[0], 0.0),
                n(names[1], 0.35),
                n(names[2], 0.7),
                n(names[3], 0.25),
            ]
        };
        let operator_env = |operator: char| {
            let ids = ["atk", "dec", "sus", "rel"].map(|segment| format!("{operator}{segment}"));
            envelope(ids.each_ref().map(String::as_str))
        };
        Some(match (kind, page) {
            (Audio("reverb"), 1) => Self::Reflections {
                amount: n("Early Refl", 0.5),
                diffusion: n("Diffusion", 0.5),
                rate: n("Mod Rate", 0.3),
                depth: n("Mod Depth", 0.1),
            },
            (Audio("forge"), 0) => {
                let rate = 0.05 * 400_f64.powf(p("LFO Rate"));
                let lfo = p("LFO Drive") * (TAU * rate * time).sin();
                Self::Shaper {
                    drive: (1.0 + p("Amount") * 10.0) * (1.0 + lfo * 0.5),
                    bias: bi("Bias") * 0.5,
                    phase: time * 0.05,
                    track_level,
                }
            }
            (Audio("forge"), 1) => bars(
                &[
                    "S1 Drive", "S2 Drive", "S3 Drive", "S1 Out", "S2 Out", "S3 Out", "Env Tone",
                ],
                &["D1", "D2", "D3", "O1", "O2", "O3", "TONE"],
            ),
            (Audio("amp"), 0) => Self::Shaper {
                drive: 1.0 + p("Gain") * 12.0,
                bias: 0.0,
                phase: 0.0,
                track_level: 0.0,
            },
            (Audio("vintage"), 0) => Self::Shaper {
                drive: 1.0 + p("Drive") * 8.0,
                bias: 0.0,
                phase: 0.0,
                track_level: 0.0,
            },
            (Audio("utility"), 0) => stereo(
                bi("Balance"),
                (raw("Width", 100.0) / 100.0).clamp(0.0, 2.0),
                Some(frequency(raw("Mono Freq", 20.0))),
            ),
            (Audio("shifter"), 3) => stereo(bi("Phase"), n("Width", 0.5), None),
            (Audio("phaser"), 0) => Self::Notches {
                center: log_frequency(n("Center", 0.6), 50.0, 5000.0),
                rate: n("Rate", 0.5),
                depth: n("Depth", 0.7),
                stages: [1, 2, 3, 4, 6][(4.0 * p("Stages")).round() as usize],
                feedback: p("Feedback"),
            },
            (Audio("crush"), 0) => Self::Crush {
                levels: 2_f64.powf(1.0 + p("Bits") * 15.0),
                hold: 1 + ((1.0 - n("Rate", 1.0)) * 12.0).round() as usize,
                drive: 1.0 + p("Drive") * 4.0,
            },
            (Audio("ceiling"), 0) => Self::Limit {
                ceiling: raw("Ceiling", -0.3),
                gain: raw("Gain", 0.0),
            },
            (Audio("shutter"), 0) => Self::Gate {
                threshold: -70.0 + p("Threshold") * 70.0,
                floor: -90.0 + p("Floor") * 90.0,
            },
            (Audio("auto-gain"), 0) => Self::Levels {
                target: -36.0 + p("Target") * 36.0,
                ceiling: -12.0 + p("Ceiling") * 12.0,
            },
            (Audio("strata"), 0) => Self::Strata(p("Feedback")),
            (Audio("lens"), 0) => Self::Tilt(bi("Spectrum Tilt")),
            (Audio("beat-repeat"), 0) => Self::Repeat {
                offset: (p("Offset") * 15.0).round() as usize,
                gate: 1 + (n("Gate", 0.5) * 15.0).round() as usize,
                grid: 0.25 + p("Grid") * 1.75,
                decay: p("Decay"),
                chance: n("Chance", 1.0),
            },
            (Audio("shutter"), 1) => Self::Pattern {
                depth: p("Pattern Depth"),
                complexity: p("Pattern Complexity"),
                swing: p("Pattern Swing"),
            },
            (Audio("auto-shift"), 0) => Self::PitchCorrection {
                amount: p("Amount"),
                speed: p("Speed"),
                human: p("Human"),
            },
            (Audio("shifter"), 0) => Self::Shift(bi(if p("Mode") < 0.25 {
                "Coarse"
            } else {
                "Frequency"
            })),
            (Audio("shifter"), 1) => Self::Feedback {
                time: p("Time"),
                feedback: p("Feedback"),
            },
            (Audio("shifter"), 4) => Self::AttackRelease {
                attack: p("Attack"),
                release: p("Release"),
            },
            (Audio("prism"), 0) => Self::Crossover {
                edges: [n("Crossover Low", 0.32), n("Crossover High", 0.7)],
                gains: ["Low Gain", "Mid Gain", "High Gain"].map(bi),
            },
            (Audio("prism"), 1) => bars(
                &[
                    "Low Above Thresh",
                    "Mid Above Thresh",
                    "High Above Thresh",
                    "Low Above Ratio",
                    "Mid Above Ratio",
                    "High Above Ratio",
                    "Low Below Thresh",
                    "Mid Below Thresh",
                ],
                &["LT", "MT", "HT", "LR", "MR", "HR", "LB", "MB"],
            ),
            (Audio("vocoder"), 0) => Self::Vocoder {
                formant: bi("Formant"),
                tilt: bi("Tilt"),
            },
            (Audio("vocoder"), 1) => Self::BandCenters {
                count: 8 + (p("Bands") * 24.0).round() as usize,
                low: log_frequency(n("Low", 0.3544), 20.0, 1000.0),
                high: log_frequency(n("High", 0.6021), 2000.0, 20_000.0),
            },
            (DisplayDevice::Color { pre_enabled }, 0 | 1) => {
                let scale = (p("Scale") * 4.0).round() as usize;
                let root = (p("Root") * 11.0).round() as u32;
                let mask = if let Some(mask) = [0xab5_u16, 0x5ad, 0x295, 0x4a9].get(scale) {
                    ((mask << root) | (mask >> (12 - root))) & 0xfff
                } else {
                    [
                        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
                    ]
                    .iter()
                    .enumerate()
                    .fold(0, |mask, (i, name)| mask | (u16::from(p(name) >= 0.5) << i))
                };
                let low = 40.0 * 50_f64.powf(n("Low", 0.3));
                let high = (1000.0 * 20_f64.powf(n("High", 0.5))).max(2.0 * low);
                Self::Color {
                    mask,
                    low,
                    high,
                    amount: n("Amount", 0.5) * (0.4 + 0.6 * n("Resonance", 0.5)),
                    width: ((1.0 - n("Decay", 0.5)) * 2.0).round() as usize,
                    shift: (page == 1)
                        .then(|| bi("Post") + if pre_enabled { bi("Pre") } else { 0.0 }),
                }
            }
            (Audio("fusion"), 0) => Self::Fusion {
                crossfade: p("X-fade"),
                morph: p("Morph"),
            },
            (Audio("fusion"), 1) => Self::FusionShape {
                transient: p("Transient amount"),
                ring: p("Ring"),
                bleed: p("Bleed"),
            },
            (Audio("fusion"), 2) => bars(
                &["Morph level", "Input A level", "AUX level"],
                &["M", "A", "AUX"],
            ),
            (Midi("arpeggiator"), 0) => Self::Arp {
                octaves: raw("Octaves", 1.0).round().clamp(1.0, 4.0) as usize,
                gate: n("Gate", 0.5),
                swing: p("Swing"),
            },
            (Midi("note-length"), 0) => Self::Length {
                gate: n("Gate", 0.5),
                percent: n("Percent", 0.5),
                random: p("Random"),
                velocity: p("Vel to Len"),
                key: p("Key to Len"),
            },
            (Midi("velocity"), 0) => Self::Velocity {
                mode: raw("Mode", 0.0).round().clamp(0.0, 2.0) as u8,
                drive: raw("Drive", 1.0).clamp(0.05, 20.0),
                fixed: n("Fixed", 0.5),
                low: p("Out Low"),
                high: n("Out High", 1.0),
                random: if n("Random On", 1.0) >= 0.5 {
                    p("Random")
                } else {
                    0.0
                },
            },
            (Midi("random"), 0) => Self::Random {
                chance: p("Chance"),
                range: p("Note Range"),
                skip: p("Skip"),
            },
            (Instrument("flux"), 0) => Self::Vector {
                x: n("vecx", 0.5),
                y: n("vecy", 0.5),
                levels: ["filter", "env", "space", "gain"].map(p),
                labels: &["FILT", "ENV", "SPACE", "GAIN"],
            },
            (Instrument("twin"), 0) => Self::Vector {
                x: n("padx", 0.5),
                y: n("pady", 0.5),
                levels: ["padz", "lo.morph", "lo.macro1", "lo.macro2"].map(p),
                labels: &["Z", "MORPH", "1", "2"],
            },
            (Instrument("operator"), 0) => Self::Operator {
                algorithm: (p("algo") * 10.0).round() as usize,
                cutoff: n("filfreq", 0.85),
                feedback: p("feedback"),
                depth: n("fmdepth", 0.5),
            },
            (Instrument("operator"), 1) => bars(
                &[
                    "alevel", "blevel", "clevel", "dlevel", "acoarse", "bcoarse", "ccoarse",
                    "dcoarse",
                ],
                &["A", "B", "C", "D", "XA", "XB", "XC", "XD"],
            ),
            (Instrument("operator"), 2) => {
                Self::TwoEnvelopes([operator_env('a'), operator_env('b')])
            }
            (Instrument("operator"), 3) => {
                Self::TwoEnvelopes([operator_env('c'), operator_env('d')])
            }
            (Instrument("physical"), 1) => Self::FilterEnvelope {
                cutoff: n("noisefreq", 0.5),
                resonance: p("noisereso"),
                envelope: envelope(["noisea", "noised", "noises", "noiser"]),
            },
            (Instrument("pendulum"), 1) => Self::WaveEnvelope {
                shape: p("wave"),
                envelope: [p("attack"), p("notelen"), 0.0, p("release")],
            },
            (Instrument("aurora"), 1) => bars(
                &[
                    "warp",
                    "osc2warp",
                    "osc1level",
                    "osc2level",
                    "sublevel",
                    "unison",
                    "unidetune",
                    "gain",
                ],
                &["WRP1", "WRP2", "LVL1", "LVL2", "SUB", "UNI", "DET", "GAIN"],
            ),
            (Instrument("aurora"), 2) => Self::EnvelopeLfos {
                envelope: envelope(["env2attack", "env2decay", "env2sustain", "env2release"]),
                lfos: [
                    [n("lfo1rate", 0.4), n("lfo1depth", 0.5), p("lfo1shape")],
                    [n("lfo2rate", 0.3), n("lfo2depth", 0.5), p("lfo2shape")],
                ],
            },
            (Instrument("mosaic"), 1) => bars(
                &[
                    "detune",
                    "glide",
                    "volume",
                    "pan",
                    "relvol",
                    "rellen",
                    "velamount",
                ],
                &["DET", "GLD", "VOL", "PAN", "REL", "LEN", "VEL"],
            ),
            (Instrument("monolith"), 1) => Self::WaveEnvelope {
                shape: p("o1wave"),
                envelope: envelope(["aattack", "adecay", "asustain", "adecay"]),
            },
            (Instrument("pentad"), 1) => Self::MixerEnvelope {
                levels: ["mixa", "mixb", "mixnoise", "lforate"].map(p),
                envelope: envelope(["fattack", "fdecay", "fsustain", "frelease"]),
                envelope_first: true,
            },
            (Instrument("consort"), 1) => Self::MixerEnvelope {
                levels: ["mix1", "mix2", "mix3", "mix4"].map(p),
                envelope: envelope(["fattack", "fdecay", "fsustain", "frelease"]),
                envelope_first: false,
            },
            (Instrument("consort"), 2) => Self::ModulatedTaps {
                rate: n("lforate", 0.5),
                depth: p("lfocut"),
                time: p("dlytime"),
                feedback: p("dlyfb"),
                mix: p("dlymix"),
            },
            (Instrument("bass"), 1) => Self::WaveEnvelope {
                shape: (p("oscshape") * 0.4 + 0.6).clamp(0.0, 1.0),
                envelope: [p("fattack"), p("fdecay"), p("fsustain"), 0.2],
            },
            (Instrument("grain"), 0) => Self::Grains {
                position: p("position"),
                spray: p("spray"),
                size: p("grainsize"),
                density: p("density"),
                scan: p("scan"),
            },
            (Instrument("pendulum"), 0) => Self::Pendulum {
                count: 1 + (n("balls", 0.27) * 11.0).round() as usize,
                spread: p("spread"),
                motion: p("motion"),
            },
            (Instrument("physical"), 0) => rings("r1decay", "r1bright", "r1inharm"),
            (Instrument("physical"), 2) => rings("r2decay", "r2bright", "r2inharm"),
            (Instrument("keys"), 0) => Self::Tine {
                decay: n("decay", 0.5),
                bright: n("bright", 0.5),
                hardness: n("hard", 0.5),
                tremolo: p("tremdepth"),
                rate: 0.1 + p("tremrate") * 12.0,
            },
            (Instrument("aurora"), 0) => Self::Wavetables {
                positions: ["position", "osc2position"].map(p),
                envelope: [
                    p("attack"),
                    n("decay", 0.35),
                    n("sustain", 0.7),
                    n("release", 0.25),
                ],
            },
            (Instrument("sampler"), 1) => Self::Sample {
                region: [p("start"), n("end", 1.0)],
                loop_region: [p("loopstart"), n("loopend", 1.0)],
            },
            (Instrument("rhythm"), 0 | 1) => {
                let suffix = if page == 0 { "level" } else { "tune" };
                Self::Bars {
                    values: std::array::from_fn(|i| {
                        Some(n(&format!("{}_{suffix}", DRUM_IDS[i]), 0.5))
                    }),
                    labels: &DRUM_LABELS,
                }
            }
            (Instrument("rhythm"), 2) => {
                Self::Decays(DRUM_IDS.map(|drum| n(&format!("{drum}_decay"), 0.5)))
            }
            (Instrument("rhythm"), 3) => Self::Swing {
                swing: p("swing"),
                humanize: p("humanize"),
                accent: p("accent"),
            },
            _ => return None,
        })
    }

    pub(super) fn draw(&self, dots: &mut Dots) {
        match *self {
            Self::Shaper {
                drive,
                bias,
                phase,
                track_level,
            } => {
                let size = BOTTOM - TOP;
                let end = 2 + size;
                let shape = |input: f64| {
                    (((input + bias) * drive).tanh() - (bias * drive).tanh()) / drive.tanh()
                };
                for y in [TOP - 1, BOTTOM + 1] {
                    line(dots, [1, y], [end + 1, y], 2);
                }
                for x in [1, end + 1] {
                    line(dots, [x, TOP], [x, BOTTOM], 2);
                }
                curve(dots, 2, end + 1, 2, |x| x);
                curve(dots, 2, end + 1, 13, |x| 0.5 + 0.5 * shape(x * 2.0 - 1.0));
                if track_level > 0.01 {
                    let x = 2 + ((track_level + 1.0) * 0.5 * size as f64).round() as usize;
                    let y = row(0.5 + 0.5 * shape(track_level)).clamp(TOP + 1, BOTTOM - 1);
                    fill(dots, x - 1, y - 1, 3, 3, 15);
                }
                line(dots, [end + 8, MID], [WIDTH - 1, MID], 2);
                curve(dots, end + 8, WIDTH, 9, |x| {
                    0.5 + 0.5 * shape((TAU * (x * 2.0 + phase)).sin())
                });
            }
            Self::Bars { values, labels } => {
                let width = WIDTH / labels.len();
                for (index, label) in labels.iter().enumerate() {
                    let x = index * width + 2;
                    let height = (values[index].unwrap_or(0.0) * 30.0).round() as usize;
                    fill(dots, x, 40 - height, width - 4, height, 10);
                    if values[index].is_some() {
                        line(dots, [x, 40], [x + width - 5, 40], 4);
                    }
                    text(dots, label, x, 43, 5);
                }
            }
            Self::Stereo {
                balance,
                width,
                mono,
            } => {
                let x = (64.0 + balance * 56.0).round() as usize;
                let half = (width * 28.0).round() as usize;
                let left = x.saturating_sub(half);
                let right = (x + half).min(WIDTH - 1);
                dotted(dots, MID, 2);
                fill(dots, left, MID - 6, right - left + 1, 13, 4);
                line(dots, [x, MID - 8], [x, MID + 8], 13);
                text(dots, "L", 0, MID - 2, 5);
                text(dots, "R", 124, MID - 2, 5);
                if let Some(mono) = mono {
                    line(
                        dots,
                        [0, BOTTOM],
                        [(mono * 127.0).round() as usize, BOTTOM],
                        9,
                    );
                    text(dots, "MONO", 0, BOTTOM - 6, 5);
                }
            }
            Self::Notches {
                center,
                rate,
                depth,
                stages,
                feedback,
            } => {
                // At a fixed LFO snapshot, rate and depth move the notch bank without polling audio.
                let sweep = 0.2 * depth * (TAU * (0.125 + rate * 0.625)).sin();
                let center = (center + sweep).clamp(0.0, 1.0);
                dotted(dots, row(0.85), 2);
                curve(dots, 0, WIDTH, 13, |x| {
                    let response = (0..stages)
                        .map(|i| {
                            let notch = center
                                + (i as f64 - (stages - 1) as f64 * 0.5) * 2.2_f64.log10() / 3.0;
                            (-((x - notch) * (35.0 + feedback * 100.0)).powi(2)).exp()
                        })
                        .fold(0.0, f64::max);
                    0.85 - 0.7 * response
                });
            }
            Self::Crush {
                levels,
                hold,
                drive,
            } => {
                dotted(dots, MID, 2);
                let sine = |x: f64| (TAU * x * 2.0).sin();
                curve(dots, 0, WIDTH, 3, |x| 0.5 + 0.46 * sine(x));
                curve(dots, 0, WIDTH, 13, |x| {
                    let held = (x * 127.0).round() as usize / hold * hold;
                    let sample = (sine(held as f64 / 127.0) * drive).tanh() / drive.tanh();
                    0.5 + 0.46 * (sample * levels * 0.5).round() * 2.0 / levels
                });
            }
            Self::Limit { ceiling, gain } => {
                curve(dots, 0, WIDTH, 2, |x| x);
                curve(dots, 0, WIDTH, 13, |x| (x + gain / 60.0).min(db(ceiling)));
            }
            Self::Gate { threshold, floor } => {
                curve(dots, 0, WIDTH, 2, |x| x);
                curve(dots, 0, WIDTH, 13, |x| {
                    if x >= db(threshold) {
                        x
                    } else {
                        (db(floor) + x - db(threshold)).max(x - 1.0)
                    }
                });
            }
            Self::Levels { target, ceiling } => {
                dotted(dots, row(db(ceiling)), 9);
                line(dots, [0, row(db(target))], [127, row(db(target))], 13);
            }
            Self::Strata(feedback) => {
                fill(dots, 0, BOTTOM - 3, WIDTH, 3, 2);
                let top = BOTTOM - 6 - (feedback * 30.0).round() as usize;
                fill(dots, 0, top, 3, BOTTOM - 5 - top, 9);
            }
            Self::Tilt(tilt) => {
                dotted(dots, TOP, 2);
                curve(dots, 0, WIDTH, 5, |x| 0.5 + (x * 2.0 - 1.0) * tilt * 0.27);
            }
            Self::Repeat {
                offset,
                gate,
                grid,
                decay,
                chance,
            } => {
                for i in 0..16 {
                    let active = i >= offset && i < offset + gate;
                    let power = if active {
                        (1.0 - decay * 0.6).powf((i - offset) as f64 / grid)
                    } else {
                        0.25
                    };
                    fill(
                        dots,
                        i * 8,
                        row(power * 0.92),
                        7,
                        BOTTOM + 1 - row(power * 0.92),
                        if active {
                            if chance > 0.5 { 9 } else { 6 }
                        } else {
                            3
                        },
                    );
                }
            }
            Self::Pattern {
                depth,
                complexity,
                swing,
            } => {
                for i in 0..16 {
                    let cut =
                        hash((i * 13) as f64 + (complexity * 7.0).round()) < 0.3 + complexity * 0.5;
                    let top = row(1.0
                        - f64::from(u8::from(cut))
                            * depth
                            * if i % 2 == 0 { 1.0 } else { 1.0 - swing * 0.3 });
                    fill(dots, i * 8 + 1, top, 6, BOTTOM + 1 - top, 9);
                }
            }
            Self::Shift(offset) => {
                for i in 1..9 {
                    let x = i * 12 + 10;
                    let moved = (x as f64 + offset * 16.0).round() as usize;
                    line(dots, [x, BOTTOM - 28 / i], [x, BOTTOM], 2);
                    line(dots, [moved, BOTTOM - 34 / i], [moved, BOTTOM], 9);
                }
            }
            Self::Feedback { time, feedback } => {
                for i in 0..10 {
                    let x = (3.0 + f64::from(i) * (3.0 + 10.0 * time)).round() as usize;
                    let y = row(0.95 * feedback.powi(i));
                    line(dots, [x, y], [x, BOTTOM], 9);
                }
            }
            Self::AttackRelease { attack, release } => {
                let peak = 6 + (48.0 * attack).round() as usize;
                let end = peak + 12 + (60.0 * release).round() as usize;
                line(dots, [0, BOTTOM], [peak, TOP + 2], 9);
                line(dots, [peak, TOP + 2], [end, BOTTOM], 9);
            }
            Self::Crossover { edges, gains } => {
                let [a, b] = edges.map(|edge| (edge * 125.0).round() as usize + 1);
                let edges = [0, a.min(b), a.max(b), WIDTH - 1];
                dotted(dots, MID, 6);
                for (index, gain) in gains.into_iter().enumerate() {
                    let [left, right] = [edges[index], edges[index + 1]];
                    let y = row(0.5 + gain * 0.48);
                    if right > left + 1 {
                        fill(
                            dots,
                            left + 1,
                            y.min(MID),
                            right - left - 1,
                            y.abs_diff(MID) + 1,
                            4,
                        );
                        line(dots, [left + 1, y], [right - 1, y], 13);
                    }
                }
                for x in [a, b] {
                    line(dots, [x, TOP], [x, BOTTOM], 9);
                }
            }
            Self::Vocoder { formant, tilt } => {
                for i in 0..16 {
                    let position = i as f64 / 15.0;
                    let shape = 0.5
                        + 0.5
                            * (position * 9.0 + formant * 3.0).sin()
                            * (0.6 + 0.4 * hash(i as f64));
                    let y = row(0.3 * (0.4 + shape) * (1.0 + tilt * (position - 0.5) * 1.6));
                    fill(dots, i * 8 + 1, y, 6, BOTTOM + 1 - y, 9);
                }
            }
            Self::BandCenters { count, low, high } => {
                for i in 0..count {
                    let x = ((low + (high - low) * (i as f64 + 0.5) / count as f64) * 127.0).round()
                        as usize;
                    line(dots, [x, TOP + 4], [x, BOTTOM - 3], 9);
                }
            }
            Self::Color {
                mask,
                low,
                high,
                amount,
                width,
                shift,
            } => {
                let x_of = |hz| (frequency(hz) * 127.0).round() as usize;
                for x in (x_of(low)..=x_of(high)).step_by(2) {
                    for y in (TOP + 2..BOTTOM).step_by(2) {
                        dots[y * WIDTH + x] = 2;
                    }
                }
                for x in [x_of(low), x_of(high)] {
                    line(dots, [x, TOP], [x, BOTTOM], 6);
                }
                let height = 6 + (amount * 26.0).round() as usize;
                for midi in 12..132 {
                    let hz = 440.0 * 2_f64.powf(f64::from(midi - 69) / 12.0);
                    if hz < low || hz > high || mask & (1 << (midi % 12)) == 0 {
                        continue;
                    }
                    if shift.is_some() {
                        line(dots, [x_of(hz), BOTTOM - height / 2], [x_of(hz), BOTTOM], 5);
                    }
                    let center = x_of(hz * 2_f64.powf(shift.unwrap_or(0.0) / 12.0));
                    for x in center.saturating_sub(width)..=(center + width).min(WIDTH - 1) {
                        line(
                            dots,
                            [x, BOTTOM - height + x.abs_diff(center) * 3],
                            [x, BOTTOM],
                            if x == center { 13 } else { 9 },
                        );
                    }
                }
            }
            Self::Fusion { crossfade, morph } => {
                for i in 0..15 {
                    let position = f64::from(i) / 14.0;
                    let x = 8 + (position * 111.0).round() as usize;
                    let half = 2 + (15.0 * (position * 2.0 - 1.0).abs()).round() as usize;
                    line(dots, [x, MID - half], [x, MID + half], 2);
                }
                fill(
                    dots,
                    6 + (crossfade * 111.0).round() as usize,
                    BOTTOM - 5 - (morph * 32.0).round() as usize,
                    5,
                    5,
                    9,
                );
            }
            Self::FusionShape {
                transient,
                ring,
                bleed,
            } => {
                for i in 0..16 {
                    let value = 0.2
                        + 0.5 * ring * (i as f64 * 8.0 / 15.0).sin()
                        + 0.15 * (transient + bleed);
                    let y = row(value.clamp(0.08, 1.0) * 0.92);
                    fill(dots, i * 8 + 1, y, 6, BOTTOM + 1 - y, 9);
                }
            }
            Self::Arp {
                octaves,
                gate,
                swing,
            } => {
                let steps = 4 * octaves;
                let columns = steps.max(8);
                let width = WIDTH / columns;
                let height = (BOTTOM - TOP) / steps;
                for i in 0..columns {
                    let x = i * width
                        + if i % 2 == 0 {
                            0
                        } else {
                            (swing * width as f64 * 0.4).round() as usize
                        };
                    let y = BOTTOM - (i % steps + 1) * height;
                    let note_width = (width as f64 * gate).round() as usize;
                    fill(
                        dots,
                        x,
                        y,
                        note_width.saturating_sub(1).max(1),
                        (height - 1).max(2),
                        9,
                    );
                }
            }
            Self::Length {
                gate,
                percent,
                random,
                velocity,
                key,
            } => {
                for i in 0..8 {
                    for y in (TOP..BOTTOM).step_by(2) {
                        dots[y * WIDTH + i * 16] = 2;
                    }
                    let length = (gate * 0.5
                        + percent * 0.5
                        + (hash(i as f64) - 0.5) * random
                        + (i as f64 % 3.0 - 1.0) * velocity * 0.2
                        + (i as f64 % 4.0 - 1.5) * key * 0.1)
                        .clamp(0.05, 1.6);
                    fill(
                        dots,
                        i * 16 + 1,
                        TOP + 3 + i * 5 % 32,
                        (length * 15.0).round() as usize,
                        3,
                        13,
                    );
                }
            }
            Self::Velocity {
                mode,
                drive,
                fixed,
                low,
                high,
                random,
            } => {
                let (low, high) = (low.min(high), low.max(high));
                let map = |input: f64| {
                    let bipolar = input * 2.0 - 1.0;
                    let output = match mode {
                        2 => fixed,
                        1 => 0.5 + bipolar.signum() * bipolar.abs().powf(drive.recip()) * 0.5,
                        _ => input.powf(drive.recip()),
                    };
                    low + output * (high - low)
                };
                curve(dots, 20, 108, 2, |x| x);
                if random > 0.01 {
                    for x in (20..108).step_by(3) {
                        let y = map((x - 20) as f64 / 87.0);
                        line(
                            dots,
                            [x, row(y + random * 0.3)],
                            [x, row(y - random * 0.3)],
                            5,
                        );
                    }
                }
                curve(dots, 20, 108, 13, map);
                text(
                    dots,
                    ["CURVE", "COMPAND", "FIXED"][usize::from(mode)],
                    0,
                    TOP,
                    5,
                );
            }
            Self::Random {
                chance,
                range,
                skip,
            } => {
                dotted(dots, MID, 2);
                for i in 0..16 {
                    let seed = i as f64;
                    let touched = hash(seed) < chance;
                    let pitch = if touched {
                        (hash(seed + 3.0) - 0.5) * range * 32.0
                    } else {
                        0.0
                    };
                    let x = i * 8 + 1;
                    if hash(seed + 7.0) < skip * 0.5 {
                        line(dots, [x, MID], [x + 5, MID], 3);
                    } else {
                        fill(
                            dots,
                            x,
                            (MID as f64 - pitch).round() as usize - 1,
                            6,
                            3,
                            if touched { 9 } else { 4 },
                        );
                    }
                }
            }
            Self::PitchCorrection {
                amount,
                speed,
                human,
            } => {
                for i in 0..7 {
                    dotted(dots, TOP + i * 6, 2);
                }
                let note = |t: f64| {
                    3.0 + (hash(t.floor()) * 3.0).floor()
                        + 0.35 * (t * 9.0).sin()
                        + 0.2 * (t * 2.3).sin()
                };
                curve(dots, 0, WIDTH, 5, |x| note(x * 127.0 / 60.0) / 6.0);
                curve(dots, 0, WIDTH, 13, |x| {
                    let t = x * 127.0 / 60.0;
                    let input = note(t);
                    let pull = amount
                        * (1.0 - (-t.fract() * (2.0 + speed * 30.0)).exp())
                        * (1.0 - human * 0.4);
                    (input + (input.round() - input) * pull) / 6.0
                });
            }
            Self::Vector {
                x,
                y,
                levels,
                labels,
            } => {
                for edge in [2, 39] {
                    line(dots, [edge, TOP], [edge, BOTTOM], 3);
                }
                for edge in [TOP, BOTTOM] {
                    line(dots, [2, edge], [39, edge], 3);
                }
                fill(
                    dots,
                    2 + (x * 35.0).round() as usize,
                    row(y).clamp(TOP + 1, BOTTOM - 1) - 1,
                    3,
                    3,
                    13,
                );
                for (i, value) in levels.into_iter().enumerate() {
                    let y = TOP + 2 + i * 9;
                    text(dots, labels[i], 45, y, 6);
                    fill(dots, 72, y + 1, (value * 54.0).round() as usize, 3, 9);
                }
            }
            Self::Grains {
                position,
                spray,
                size,
                density,
                scan,
            } => {
                for x in 0..WIDTH {
                    let x_phase = x as f64;
                    let half = (3.75
                        + 11.25 * ((x_phase * 0.11).sin() * (x_phase * 0.037 + 1.0).sin()).abs())
                    .round() as usize;
                    line(dots, [x, MID - half], [x, MID + half], 3);
                }
                let count = 2 + (density * 14.0).round() as usize;
                for i in 0..count {
                    let life = i as f64 / count as f64;
                    let x = ((position + (hash(i as f64 * 7.0) - 0.5) * spray + scan * life * 0.1)
                        .rem_euclid(1.0)
                        * 127.0)
                        .round() as usize;
                    let amp = (std::f64::consts::PI * life).sin();
                    fill(
                        dots,
                        x,
                        MID - (amp * 12.0).round() as usize,
                        1 + (size * 10.0).round() as usize,
                        2,
                        (6.0 + 9.0 * amp).round() as u8,
                    );
                }
                let x = (position * 127.0).round() as usize;
                for y in (TOP..=BOTTOM).step_by(2) {
                    dots[y * WIDTH + x] = 13;
                }
            }
            Self::Pendulum {
                count,
                spread,
                motion,
            } => {
                line(dots, [0, TOP], [127, TOP], 6);
                for i in 0..count {
                    let anchor = (128.0 * (i as f64 + 0.5) / count as f64).round() as usize;
                    let angle =
                        (TAU * motion * 0.25 * (1.0 + spread * i as f64 * 0.08)).sin() * 0.7;
                    let x = (anchor as f64 + angle.sin() * 18.0)
                        .round()
                        .clamp(1.0, 126.0) as usize;
                    let y = TOP + (angle.cos() * 30.0).round() as usize;
                    line(dots, [anchor, TOP], [x, y], 5);
                    fill(dots, x - 1, y - 1, 3, 3, 13);
                }
            }
            Self::Rings {
                decay,
                bright,
                inharmonicity,
            } => {
                for i in 1..=8 {
                    let harmonic = f64::from(i);
                    let x =
                        (harmonic * 6.5 * (1.0 + inharmonicity * harmonic * 0.1)).round() as usize;
                    let amplitude = harmonic.powf(-1.5 + bright * 1.3);
                    line(dots, [x, row(amplitude)], [x, BOTTOM], 9);
                }
                curve(dots, 62, WIDTH, 13, |x| (-x / (0.04 + decay * 0.45)).exp());
            }
            Self::Tine {
                decay,
                bright,
                hardness,
                tremolo,
                rate,
            } => {
                dotted(dots, MID, 2);
                curve(dots, 0, WIDTH, 13, |position| {
                    let t = position * 3.0;
                    let x = position * 127.0;
                    let env = (-t * 2.3 / (0.3 + decay * 5.0)).exp()
                        * (1.0 - tremolo * 0.5 * (1.0 + (TAU * rate * t).sin()));
                    let tone = (x * 0.9).sin()
                        + bright * 0.4 * (x * 2.7).sin()
                        + hardness * 0.3 * (-t * 20.0).exp() * (x * 5.1).sin();
                    0.5 + 0.3 * env * tone
                });
            }
            Self::Wavetables {
                positions,
                envelope,
            } => {
                for (position, intensity) in [(positions[1], 5), (positions[0], 13)] {
                    curve(dots, 0, 75, intensity, |x| {
                        let phase = TAU * x;
                        let drive = 1.0 + position * 2.0;
                        let harmonics = position * 0.8 * (phase * 3.0).sin()
                            + position * position * 0.5 * (phase * 5.0).sin();
                        0.5 + 0.5 * ((phase.sin() + harmonics) * drive).tanh() / drive.tanh()
                    });
                }
                line(dots, [78, TOP], [78, BOTTOM], 2);
                adsr(dots, 81, 127, envelope);
            }
            Self::Sample {
                region,
                loop_region,
            } => {
                for x in 0..WIDTH {
                    let t = x as f64 / 127.0;
                    let wave = ((x as f64 * 0.7).sin() * (x as f64 * 0.13).cos()).abs();
                    let half = ((0.2 + 0.8 * (-t * 3.0).exp()) * (0.5 + 0.5 * wave) * 17.0).round()
                        as usize;
                    let level = if (region[0]..=region[1]).contains(&t) {
                        9
                    } else {
                        2
                    };
                    line(dots, [x, MID - half], [x, MID + half], level);
                    if (loop_region[0]..=loop_region[1]).contains(&t) {
                        dots[BOTTOM * WIDTH + x] = 13;
                    }
                }
                for point in region {
                    let x = (point * 127.0).round() as usize;
                    line(dots, [x, TOP], [x, BOTTOM], 13);
                }
                for point in loop_region {
                    let x = (point * 127.0).round() as usize;
                    for y in (TOP..BOTTOM).step_by(2) {
                        dots[y * WIDTH + x] = dots[y * WIDTH + x].max(5);
                    }
                }
            }
            Self::Decays(values) => {
                for (i, decay) in values.into_iter().enumerate() {
                    curve(dots, 16 * i, 16 * i + 14, 9, |x| {
                        0.2 + 0.8 * (-x / (0.04 + 0.45 * decay)).exp()
                    });
                    text(dots, DRUM_LABELS[i], i * 16, 43, 5);
                }
            }
            Self::Operator {
                algorithm,
                cutoff,
                feedback,
                depth,
            } => {
                const LAYOUTS: [&[&str]; 11] = [
                    &["A", "B", "C", "D"],
                    &["AB", "C", "D"],
                    &["A", "BC", "D"],
                    &["A", "B", "CD"],
                    &["AB", "CD"],
                    &["A", "BCD"],
                    &["AC", "BD"],
                    &["ABC", "D"],
                    &["A", "B", "C", "D"],
                    &["AB", "CD"],
                    &["ABCD"],
                ];
                let rows = LAYOUTS[algorithm];
                let height = 36 / rows.len();
                for (index, operators) in rows.iter().enumerate() {
                    let y = TOP + index * height + 1;
                    for (column, operator) in operators.chars().enumerate() {
                        let x = 4 + column * 18 + (4 - operators.len()) * 9;
                        let level = if index + 1 == rows.len() { 13 } else { 9 };
                        let bottom = y + (height - 2).min(8) - 1;
                        for edge in [y, bottom] {
                            line(dots, [x, edge], [x + 11, edge], level);
                        }
                        for edge in [x, x + 11] {
                            line(dots, [edge, y], [edge, bottom], level);
                        }
                        text(dots, operator.encode_utf8(&mut [0; 4]), x + 4, y + 1, level);
                        if index > 0 {
                            let link = (3.0 + depth * 10.0).round() as u8;
                            line(
                                dots,
                                [x + 6, y - height + (height - 2).min(8)],
                                [x + 6, y - 1],
                                link,
                            );
                        }
                        if operator == 'A' && feedback > 0.02 {
                            let level = (4.0 + feedback * 10.0).round() as u8;
                            line(dots, [x + 5, y - 1], [x + 15, y - 1], level);
                            line(dots, [x + 15, y - 1], [x + 15, y + 1], level);
                        }
                    }
                }
                line(dots, [78, TOP], [78, BOTTOM], 2);
                curve(dots, 81, WIDTH, 9, |x| {
                    0.15 + 0.7 / (1.0 + ((x - cutoff) * 26.0).exp())
                });
            }
            Self::TwoEnvelopes([left, right]) => {
                adsr(dots, 0, 60, left);
                line(dots, [63, TOP], [63, BOTTOM], 2);
                adsr(dots, 66, 127, right);
            }
            Self::EnvelopeLfos {
                envelope,
                lfos: [first, second],
            } => {
                adsr(dots, 0, 60, envelope);
                line(dots, [63, TOP], [63, BOTTOM], 2);
                for ([rate, depth, shape], level) in [(second, 5), (first, 13)] {
                    curve(dots, 66, WIDTH, level, |x| {
                        let cycle = x * (1.0 + rate * 4.0);
                        let phase = cycle.fract();
                        let value = match (shape * 3.0).round() as u8 {
                            1 => 1.0 - 4.0 * (phase - 0.5).abs(),
                            2 if phase < 0.5 => 1.0,
                            2 => -1.0,
                            3 => hash(cycle.floor()) * 2.0 - 1.0,
                            _ => (TAU * phase).sin(),
                        };
                        0.5 + 0.45 * depth.max(0.15) * value
                    });
                }
            }
            Self::FilterEnvelope {
                cutoff,
                resonance,
                envelope,
            } => {
                curve(dots, 0, 56, 13, |x| {
                    0.12 + 0.76 * (-((x - cutoff) * (3.0 + resonance * 22.0)).powi(2)).exp()
                });
                line(dots, [58, TOP], [58, BOTTOM], 2);
                adsr(dots, 60, 127, envelope);
            }
            Self::WaveEnvelope { shape, envelope } => {
                curve(dots, 0, 61, 13, |x| {
                    let phase = (x * 2.0).fract();
                    let sample = match (shape * 3.0).round() as u8 {
                        1 => 4.0 * (phase - 0.5).abs() - 1.0,
                        2 => phase * 2.0 - 1.0,
                        3 => {
                            if phase < 0.5 {
                                1.0
                            } else {
                                -1.0
                            }
                        }
                        _ => (TAU * phase).sin(),
                    };
                    0.5 + 0.45 * sample
                });
                line(dots, [63, TOP], [63, BOTTOM], 2);
                adsr(dots, 66, 127, envelope);
            }
            Self::MixerEnvelope {
                levels,
                envelope,
                envelope_first,
            } => {
                let (env_start, bars_start) = if envelope_first { (0, 66) } else { (66, 0) };
                line(dots, [63, TOP], [63, BOTTOM], 2);
                adsr(dots, env_start, env_start + 60, envelope);
                for (i, value) in levels.into_iter().enumerate() {
                    let x = bars_start + 1 + i * 15;
                    let y = row(value);
                    fill(dots, x, y, 12, BOTTOM + 1 - y, 9);
                }
            }
            Self::ModulatedTaps {
                rate,
                depth,
                time,
                feedback,
                mix,
            } => {
                curve(dots, 0, 61, 13, |x| {
                    let phase = (x * (1.0 + rate * 4.0)).fract();
                    0.5 + depth.max(0.15) * 0.45 * (4.0 * (phase - 0.5).abs() - 1.0)
                });
                line(dots, [63, TOP], [63, BOTTOM], 2);
                for i in 0..8 {
                    let x = (66.0 + f64::from(i) * (3.0 + 11.0 * time)).round() as usize;
                    if x >= WIDTH {
                        break;
                    }
                    line(dots, [x, row(mix * feedback.powi(i))], [x, BOTTOM], 9);
                }
            }
            Self::Reflections {
                amount,
                diffusion,
                rate,
                depth,
            } => {
                for (i, gain) in [1.0, 0.78, 0.86, 0.62, 0.66, 0.5, 0.42, 0.34]
                    .into_iter()
                    .enumerate()
                {
                    let x = (2.0 + i as f64 * (7.0 + 0.8 * diffusion)).round() as usize;
                    line(dots, [x, row(gain * amount)], [x, BOTTOM], 9);
                }
                line(dots, [66, TOP], [66, BOTTOM], 2);
                curve(dots, 70, WIDTH, 13, |x| {
                    0.5 + 0.45 * depth.max(0.1) * (TAU * x * (1.0 + 4.0 * rate)).sin()
                });
            }
            Self::Swing {
                swing,
                humanize,
                accent,
            } => {
                for i in 0..16 {
                    let x = (i as f64 * 8.0
                        + f64::from(i % 2) * swing * 4.0
                        + (hash(i as f64 * 3.1) - 0.5) * humanize * 3.0)
                        .round() as usize;
                    let height = (if i % 4 == 0 { 0.6 + 0.4 * accent } else { 0.45 } * 26.0).round()
                        as usize;
                    fill(dots, x, BOTTOM - 6 - height, 5, height, 9);
                }
            }
        }
    }
}

const DRUM_IDS: [&str; 8] = ["v0", "v1", "v2", "v3", "v4", "v5", "v6", "v7"];
const DRUM_LABELS: [&str; 8] = ["KICK", "SNR", "CLAP", "RIM", "CH", "OH", "TOM", "PERC"];

fn db(gain: f64) -> f64 {
    (gain + 60.0) / 60.0
}

fn hash(value: f64) -> f64 {
    ((value * 12.9898 + 78.233).sin() * 43_758.545_3).rem_euclid(1.0)
}

fn dotted(dots: &mut Dots, y: usize, level: u8) {
    for x in (0..WIDTH).step_by(2) {
        dots[y * WIDTH + x] = dots[y * WIDTH + x].max(level);
    }
}

fn fill(dots: &mut Dots, x: usize, y: usize, width: usize, height: usize, level: u8) {
    for row in y..(y + height).min(BOTTOM + 1) {
        for dot in &mut dots[row * WIDTH + x..row * WIDTH + (x + width).min(WIDTH)] {
            *dot = (*dot).max(level);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f0808_dedicated_previews_keep_extreme_controls_inside_the_4_bit_body() {
        use DisplayDevice::{Audio, Instrument, Midi};

        let pages: &[(DisplayDevice, &[usize])] = &[
            (Audio("forge"), &[0, 1]),
            (Audio("reverb"), &[1]),
            (Audio("amp"), &[0]),
            (Audio("vintage"), &[0]),
            (Audio("utility"), &[0]),
            (Audio("shifter"), &[0, 1, 3, 4]),
            (Audio("phaser"), &[0]),
            (Audio("crush"), &[0]),
            (Audio("ceiling"), &[0]),
            (Audio("shutter"), &[0, 1]),
            (Audio("auto-gain"), &[0]),
            (Audio("strata"), &[0]),
            (Audio("lens"), &[0]),
            (Audio("beat-repeat"), &[0]),
            (Audio("auto-shift"), &[0]),
            (Audio("prism"), &[0, 1]),
            (Audio("vocoder"), &[0, 1]),
            (DisplayDevice::Color { pre_enabled: false }, &[0, 1]),
            (Audio("fusion"), &[0, 1, 2]),
            (Midi("arpeggiator"), &[0]),
            (Midi("note-length"), &[0]),
            (Midi("velocity"), &[0]),
            (Midi("random"), &[0]),
            (Instrument("operator"), &[0, 1, 2, 3]),
            (Instrument("flux"), &[0]),
            (Instrument("twin"), &[0]),
            (Instrument("grain"), &[0]),
            (Instrument("pendulum"), &[0, 1]),
            (Instrument("physical"), &[0, 1, 2]),
            (Instrument("keys"), &[0]),
            (Instrument("aurora"), &[0, 1, 2]),
            (Instrument("mosaic"), &[1]),
            (Instrument("sampler"), &[1]),
            (Instrument("rhythm"), &[0, 1, 2, 3]),
            (Instrument("monolith"), &[1]),
            (Instrument("pentad"), &[1]),
            (Instrument("consort"), &[1, 2]),
            (Instrument("bass"), &[1]),
        ];
        for &(kind, indices) in pages {
            for &page in indices {
                for value in [0.0, 0.5, 1.0] {
                    let preview = Dedicated::for_device(
                        kind,
                        page,
                        |_, _| value,
                        |_, fallback| fallback,
                        0.0,
                        value,
                    );
                    let preview = preview.unwrap_or_else(|| panic!("missing {kind:?} page {page}"));
                    let mut dots = [0; WIDTH * super::super::super::HEIGHT];
                    preview.draw(&mut dots);
                    assert!(
                        dots[..8 * WIDTH].iter().all(|&dot| dot == 0),
                        "{kind:?} page {page}"
                    );
                    assert!(
                        dots[8 * WIDTH..].iter().any(|&dot| dot > 0),
                        "{kind:?} page {page}"
                    );
                    assert!(dots.iter().all(|&dot| dot <= 15), "{kind:?} page {page}");
                }
            }
        }
    }
}
