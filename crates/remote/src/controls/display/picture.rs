// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Device/page pictures follow DeviceDisplays at Nota ea4778c2.

use super::{HEIGHT, WIDTH};
use crate::controls::{
    ControlBinding, ControlDevice, DisplayDevice, DisplayProfile, DisplayReadback,
};

mod dedicated;
use dedicated::Dedicated;

const TOP: usize = 9;
const BOTTOM: usize = HEIGHT - 2;
const MID: usize = (TOP + BOTTOM) / 2;
/// Last column of a filter that shares its page with an envelope.
const HALF: usize = 74;
type Dots = [u8; WIDTH * HEIGHT];

/// A filter's magnitude, with frequencies as a fraction of the way from 20 Hz to 20 kHz.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::controls) struct Response {
    cutoff: f64,
    resonance: f64,
    /// 1 high-pass, 2 band-pass, 3 notch, otherwise low-pass.
    mode: u8,
    steep: bool,
}

impl Response {
    fn db(self, x: f64) -> f64 {
        let ratio = 1000_f64.powf(x - self.cutoff);
        let q = 0.5 + self.resonance * 11.0;
        let real = 1.0 - ratio * ratio;
        let imag = ratio / q;
        let numerator = match self.mode {
            1 => ratio * ratio,
            2 => imag,
            3 => real.abs(),
            _ => 1.0,
        };
        let magnitude = numerator / real.hypot(imag);
        let db = 20.0 * magnitude.max(1e-5).log10();
        if self.steep && self.mode != 3 {
            2.0 * db
        } else {
            db
        }
    }

    /// The response from +18 dB at the top of the graph to -42 dB at the bottom, over a fill.
    fn draw(self, dots: &mut Dots, start: usize, end: usize, level: u8, gain: f64) {
        let gain = 20.0 * gain.log10();
        let height = |x| (42.0 + self.db(x) + gain) / 60.0;
        for x in start..end {
            shade(
                dots,
                x,
                row(height((x - start) as f64 / (end - start - 1) as f64)),
            );
        }
        curve(dots, start, end, level, height);
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::controls) enum Picture {
    Filter {
        cutoff: f64,
        resonance: f64,
        morph: f64,
    },
    VoltFilter {
        filter: Response,
        envelope: [f64; 4],
    },
    /// An instrument's filter, which its live spectrum passes through.
    Voice {
        filter: Response,
        envelope: [f64; 4],
    },
    /// The same filter across the whole page, driven by 1 to 1.5 times.
    Tone {
        filter: Response,
        gain: f64,
    },
    BandPass {
        low: f64,
        high: f64,
    },
    Envelope([f64; 4]),
    Sweep {
        rate: f64,
        depth: f64,
        shape: f64,
    },
    Transfer {
        threshold: f64,
        ratio: f64,
        knee: f64,
        makeup: f64,
    },
    Tail {
        decay: f64,
        predelay: f64,
        damping: f64,
        frozen: bool,
    },
    Taps {
        left: f64,
        right: f64,
        feedback: f64,
    },
    Eq([Option<[f64; 4]>; 8]),
    Dedicated(Dedicated),
    Notes {
        notes: [Option<f64>; 12],
        length: f64,
    },
}

impl Picture {
    pub(in crate::controls) fn for_device(
        profile: &DisplayProfile,
        device: &ControlDevice,
        page: usize,
        readback: Option<&DisplayReadback>,
        track_level: f64,
    ) -> Option<Self> {
        let param = |names: &[&str]| {
            names.iter().find_map(|name| {
                device
                    .pages
                    .iter()
                    .flat_map(|page| &page.knobs)
                    .chain(&profile.unpaged)
                    .find(|knob| {
                        knob.name.eq_ignore_ascii_case(name) && knob.normalized.is_finite()
                    })
            })
        };
        let opt = |names: &[&str]| param(names).map(|knob| knob.normalized.clamp(0.0, 1.0));
        let n = |names: &[&str], fallback| opt(names).unwrap_or(fallback);
        let raw = |name: &str, fallback| {
            param(&[name]).map_or(fallback, |knob| match knob.binding {
                ControlBinding::DeviceParameter { min, max, .. } => {
                    min + (max - min) * knob.normalized.clamp(0.0, 1.0)
                }
                _ => knob.normalized,
            })
        };
        let time = match readback {
            Some(DisplayReadback::ForgeElapsed(elapsed)) => elapsed.as_secs_f64(),
            _ => 0.0,
        };
        let kind = profile.kind;
        let drawn = profile.pictures.get(page).copied().flatten();
        let page = drawn.unwrap_or(usize::MAX);
        if drawn.is_some()
            && let Some(preview) = Dedicated::for_device(
                kind,
                page,
                |name, fallback| n(&[name], fallback),
                raw,
                time,
                track_level,
            )
        {
            return Some(Self::Dedicated(preview));
        }
        let env = || {
            Some([
                opt(&[
                    "attack",
                    "envattack",
                    "envatk",
                    "atk",
                    "ampattack",
                    "amp_env_attack",
                    "a_attack",
                    "env1attack",
                    "aattack",
                ])?,
                n(
                    &[
                        "decay",
                        "envdecay",
                        "envdec",
                        "ampdecay",
                        "amp_env_decay",
                        "a_decay",
                        "env1decay",
                        "adecay",
                    ],
                    0.35,
                ),
                n(
                    &[
                        "sustain",
                        "envsustain",
                        "envsus",
                        "ampsustain",
                        "amp_env_sustain",
                        "a_sustain",
                        "env1sustain",
                        "asustain",
                    ],
                    0.7,
                ),
                n(
                    &[
                        "release",
                        "envrelease",
                        "envrel",
                        "rel",
                        "amprelease",
                        "amp_env_release",
                        "a_release",
                        "env1release",
                        "arelease",
                        "adecay",
                    ],
                    0.25,
                ),
            ])
        };
        let step = |name, steps: f64| (n(&[name], 0.0) * steps).round() as usize;
        let sweep = || Self::Sweep {
            rate: n(
                &[
                    "LFO Rate", "Rate", "Wow Rate", "Mod Rate", "lfo1rate", "lforate",
                ],
                0.3,
            ),
            depth: n(
                &[
                    "LFO Amt",
                    "Depth",
                    "Amount",
                    "Wow Depth",
                    "Mod Depth",
                    "lfo1depth",
                ],
                0.5,
            ),
            shape: n(
                &["LFO Wave", "Wave", "Osc1 Wave", "osc1wave", "Osc Shape"],
                0.0,
            ),
        };
        let note = |values, length| Self::Notes {
            notes: values,
            length,
        };
        Some(match (kind, page) {
            (DisplayDevice::Audio("eq" | "dynamic-eq"), _) => Self::Eq(std::array::from_fn(|i| {
                let band = i + 1;
                if raw(&format!("{band} On"), 0.0) < 0.5 {
                    return None;
                }
                Some([
                    frequency(raw(&format!("{band} Freq"), 1000.0)),
                    raw(&format!("{band} Gain"), 0.0),
                    raw(&format!("{band} Q"), 0.7).clamp(0.025, 40.0),
                    raw(&format!("{band} Type"), 2.0),
                ])
            })),
            _ if drawn.is_none() => return None,
            (DisplayDevice::Audio("auto-filter"), 0) => Self::Filter {
                cutoff: n(&["Freq"], 0.55),
                resonance: n(&["Res"], 0.1),
                morph: n(&["Morph"], 0.0),
            },
            (DisplayDevice::Audio("compressor"), 0) => Self::Transfer {
                threshold: raw("Thresh", -18.0),
                ratio: raw("Ratio", 3.0).max(1.0),
                knee: raw("Knee", 0.0),
                makeup: raw("Makeup", 0.0),
            },
            (DisplayDevice::Audio("compressor"), 1) => Self::BandPass {
                low: frequency(raw("SC HP", 20.0)),
                high: frequency(raw("SC LP", 20_000.0)),
            },
            (DisplayDevice::Audio("reverb" | "chamber"), 0) => Self::Tail {
                decay: n(&["Decay", "Algo Decay"], 0.5),
                predelay: n(&["Pre-Delay", "Algo Predelay"], 0.0),
                damping: n(&["HF Damp", "Algo Damping"], 0.5),
                frozen: n(&["Freeze"], 0.0) >= 0.5,
            },
            (DisplayDevice::Audio("delay"), 0) => {
                let times = if n(&["Sync"], 0.0) >= 0.5 {
                    ["Div L", "Div R"]
                } else {
                    ["Time L", "Time R"]
                };
                let left = n(&[times[0]], 0.35);
                Self::Taps {
                    left,
                    right: if n(&["Link L/R"], 0.0) >= 0.5 {
                        left
                    } else {
                        n(&[times[1]], 0.35)
                    },
                    feedback: n(&["Feedback"], 0.38),
                }
            }
            (DisplayDevice::Audio("amp"), 1) => {
                let mut bands = [None; 8];
                bands[0] = Some([
                    log_frequency(n(&["Low Cut"], 0.0), 20.0, 300.0),
                    0.0,
                    0.7,
                    0.0,
                ]);
                bands[1] = Some([
                    log_frequency(n(&["High Cut"], 1.0), 2000.0, 20_000.0),
                    0.0,
                    0.7,
                    4.0,
                ]);
                bands[2] = Some([
                    log_frequency(n(&["Mid Freq"], 0.5), 200.0, 2000.0),
                    (n(&["Middle"], 0.5) - 0.5) * 18.0,
                    0.8,
                    2.0,
                ]);
                bands[3] = Some([
                    frequency(4000.0),
                    -n(&["Mic Distance"], 0.0) * 12.0,
                    0.7,
                    3.0,
                ]);
                Self::Eq(bands)
            }
            (DisplayDevice::Audio("eq3"), 0) => {
                let mut bands = [None; 8];
                let low = frequency(50.0 * 40_f64.powf(n(&["Low Freq"], 0.44)));
                let high = frequency(200.0 * 90_f64.powf(n(&["High Freq"], 0.45)));
                let gain = |name| (n(&[name], 0.8) - 0.8) * 60.0;
                bands[0] = Some([low, gain("Low"), 0.7, 1.0]);
                bands[1] = Some([(low + high) * 0.5, gain("Mid"), 0.5, 2.0]);
                bands[2] = Some([high, gain("High"), 0.7, 3.0]);
                Self::Eq(bands)
            }
            (DisplayDevice::Audio("chamber"), 1) => Self::BandPass {
                low: log_frequency(n(&["EQ Low Cut"], 0.0), 20.0, 2000.0),
                high: log_frequency(n(&["EQ High Cut"], 1.0), 1000.0, 20_000.0),
            },
            (DisplayDevice::Audio("beat-repeat"), 1) => {
                let center = n(&["Filter Freq"], 0.5);
                let half = n(&["Filter Width"], 0.5) * 0.35 + 0.025;
                Self::BandPass {
                    low: (center - half).max(0.0),
                    high: (center + half).min(1.0),
                }
            }
            (DisplayDevice::Audio("vintage"), 1) => Self::Sweep {
                rate: n(&["Wow Rate"], 0.3),
                depth: n(&["Wow"], 0.3),
                shape: 0.0,
            },
            (DisplayDevice::Audio("shifter"), 2) => Self::Sweep {
                rate: n(&["Rate"], 0.5),
                depth: n(&["LFO amount"], 0.15),
                shape: 0.0,
            },
            (DisplayDevice::Audio("auto-filter" | "reverb" | "delay"), 1)
            | (DisplayDevice::Audio("chorus" | "flanger" | "auto-pan"), 0) => sweep(),
            (
                DisplayDevice::Instrument(
                    instrument @ ("synth" | "sampler" | "mosaic" | "volt" | "bass" | "monolith"
                    | "pentad" | "consort"),
                ),
                0,
            ) => {
                let mode = match instrument {
                    "volt" => step("fil1type", 3.0),
                    "bass" => step("filtype", 3.0),
                    // These count from "off", which the pinned page draws as low-pass.
                    "synth" => step("filtype", 3.0).saturating_sub(1),
                    "sampler" | "mosaic" => step("filtertype", 3.0).saturating_sub(1),
                    _ => 0,
                };
                let envelope = if instrument == "monolith" {
                    let [attack, decay, sustain] =
                        [("fattack", 0.0), ("fdecay", 0.35), ("fsustain", 0.7)]
                            .map(|(name, fallback)| n(&[name], fallback));
                    [attack, decay, sustain, decay]
                } else {
                    env()?
                };
                Self::Voice {
                    filter: Response {
                        cutoff: n(&["cutoff", "fil1freq", "filfreq"], 1.0),
                        resonance: n(&["resonance", "reso", "fil1reso", "filreso", "emph"], 0.1),
                        mode: mode as u8,
                        steep: n(&["fil1slope", "filslope"], 0.0) >= 0.5,
                    },
                    envelope,
                }
            }
            (DisplayDevice::Instrument("twin"), 2) => Self::Voice {
                filter: Response {
                    cutoff: n(&["lo.a.mmcut"], 1.0),
                    resonance: n(&["lo.a.mmres"], 0.0),
                    // Twin counts low-, band- and high-pass, then notch.
                    mode: [0, 2, 1, 3][step("lo.a.mmmode", 3.0)],
                    steep: false,
                },
                envelope: [
                    n(&["lo.a.aenva"], 0.0),
                    n(&["lo.a.aenvd"], 0.4),
                    n(&["lo.a.aenvs"], 1.0),
                    n(&["lo.a.aenvr"], 0.25),
                ],
            },
            (DisplayDevice::Instrument("grain"), 1) => Self::Envelope(env()?),
            (DisplayDevice::Instrument("volt"), 2) => Self::VoltFilter {
                filter: Response {
                    cutoff: log_frequency(n(&["fil2freq"], 0.7), 20.0, 18_000.0),
                    resonance: n(&["fil2reso"], 0.15),
                    mode: step("fil2type", 3.0) as u8,
                    steep: n(&["fil2slope"], 0.0) >= 0.5,
                },
                envelope: [
                    n(&["fattack"], 0.02),
                    n(&["fdecay"], 0.4),
                    n(&["fsustain"], 0.25),
                    n(&["frelease"], 0.3),
                ],
            },
            (DisplayDevice::Instrument("volt"), 3) => sweep(),
            (DisplayDevice::Instrument("aurora"), 3) => Self::Tone {
                filter: Response {
                    cutoff: n(&["cutoff"], 0.55),
                    resonance: n(&["resonance"], 0.1),
                    mode: step("fil1type", 4.0) as u8,
                    steep: false,
                },
                gain: 1.0 + n(&["fxdrive"], 0.0) * 0.5,
            },
            (DisplayDevice::Instrument("keys"), 1) => {
                let mut bands = [None; 8];
                bands[0] = Some([frequency(120.0), (n(&["bass"], 0.5) - 0.5) * 24.0, 0.7, 1.0]);
                bands[1] = Some([
                    frequency(3000.0),
                    (n(&["treble"], 0.5) - 0.5) * 24.0,
                    0.7,
                    3.0,
                ]);
                Self::Eq(bands)
            }
            (DisplayDevice::Instrument("synth" | "volt"), 1) => Self::Sweep {
                rate: 0.25,
                depth: 1.0,
                shape: n(&["Wave", "Osc1 Wave", "osc1wave", "Osc Shape"], 0.0),
            },
            (DisplayDevice::Midi("chord"), 0) => note(
                std::array::from_fn(|index| {
                    if index == 0 {
                        return (n(&["Keep Root"], 1.0) >= 0.5).then_some(0.5);
                    }
                    let enabled = index <= 6 && n(&[&format!("On {index}")], 0.0) >= 0.5;
                    enabled.then(|| n(&[&format!("Voice {index}")], 0.5))
                }),
                n(&["Strum"], 0.25),
            ),
            (DisplayDevice::Midi("scale"), 0) => note(
                std::array::from_fn(|index| {
                    (n(&[&format!("Mask {index}")], 0.0) >= 0.5).then(|| {
                        (index + raw("Root", 0.0).round() as usize).rem_euclid(12) as f64 / 11.0
                    })
                }),
                0.0,
            ),
            _ => return None,
        })
    }

    pub(super) fn accepts(&self, reading: &DisplayReadback) -> bool {
        matches!(
            (self, reading),
            (Self::Transfer { .. }, DisplayReadback::GainReduction(_))
                | (Self::Tail { .. }, DisplayReadback::ReverbTail(_))
                | (
                    Self::Voice { .. } | Self::Tone { .. },
                    DisplayReadback::Spectrum(_)
                )
                | (
                    Self::Notes { .. }
                        | Self::Dedicated(Dedicated::Arp { .. } | Dedicated::Length { .. }),
                    DisplayReadback::MidiNotes { .. }
                )
        )
    }

    pub(super) fn draw(&self, dots: &mut Dots) {
        match *self {
            Self::Filter {
                cutoff,
                resonance,
                morph,
            } => curve(dots, 0, WIDTH, 13, |x| {
                let low = (1.0 + ((x - cutoff) * 26.0).exp()).recip();
                let response = if morph < 0.33 {
                    low
                } else if morph < 0.66 {
                    low * (1.0 - low) * 3.0
                } else {
                    1.0 - low
                };
                0.18 + response * 0.64 + resonance * 0.28 * (-180.0 * (x - cutoff).powi(2)).exp()
            }),
            Self::VoltFilter { filter, envelope } => {
                adsr(dots, 0, HALF, envelope);
                line(dots, [78, TOP], [78, BOTTOM], 2);
                filter.draw(dots, 81, WIDTH, 9, 1.0);
            }
            Self::Voice { filter, envelope } => {
                filter.draw(dots, 0, HALF + 1, 13, 1.0);
                dotted(dots, column(filter.cutoff, HALF), 5);
                line(dots, [78, TOP], [78, BOTTOM], 2);
                adsr(dots, 81, WIDTH - 1, envelope);
            }
            Self::Tone { filter, gain } => {
                for x in (0..WIDTH).step_by(2) {
                    line(dots, [x, row(0.7)], [x, row(0.7)], 1);
                }
                for hz in [100.0, 1000.0, 10_000.0] {
                    let x = column(frequency(hz), WIDTH - 1);
                    line(dots, [x, BOTTOM - 1], [x, BOTTOM], 4);
                }
                filter.draw(dots, 0, WIDTH, 13, gain);
                dotted(dots, column(filter.cutoff, WIDTH - 1), 5);
            }
            Self::BandPass { low, high } => curve(dots, 0, WIDTH, 13, |x| {
                0.15 + 0.7 / ((1.0 + ((low - x) * 28.0).exp()) * (1.0 + ((x - high) * 28.0).exp()))
            }),
            Self::Envelope(env) => adsr(dots, 0, WIDTH - 1, env),
            Self::Sweep { rate, depth, shape } => curve(dots, 0, WIDTH, 13, |x| {
                let phase = x * (1.0 + rate * 4.0);
                let sample = match (shape * 4.0).round() as u8 {
                    1 => 4.0 * (phase.fract() - 0.5).abs() - 1.0,
                    2 => phase.fract() * 2.0 - 1.0,
                    3 | 4 => {
                        if phase.fract() < 0.5 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    _ => (std::f64::consts::TAU * phase).sin(),
                };
                0.5 + 0.45 * depth.max(0.15) * sample
            }),
            Self::Transfer {
                threshold,
                ratio,
                knee,
                makeup,
            } => {
                curve(dots, 0, WIDTH, 2, |x| x);
                curve(dots, 0, WIDTH, 13, |x| {
                    let db = x * 60.0 - 60.0;
                    let excess = db - threshold;
                    let loss = if knee > 0.0 && excess.abs() < knee / 2.0 {
                        (excess + knee / 2.0).powi(2) / (2.0 * knee)
                    } else {
                        excess.max(0.0)
                    };
                    (db - loss * (1.0 - 1.0 / ratio) + makeup + 60.0) / 60.0
                });
            }
            Self::Tail {
                decay,
                predelay,
                damping,
                frozen,
            } => {
                let first = (predelay * 25.0) as usize;
                let rate = if frozen {
                    0.0
                } else {
                    1.0 / (0.08 + decay * decay)
                };
                for (gain, level) in [(1.0 + damping * 3.0, 6), (1.0, 13)] {
                    curve(dots, first, WIDTH, level, |x| (-x * rate * gain).exp());
                }
            }
            Self::Taps {
                left,
                right,
                feedback,
            } => {
                for (spacing, base, level) in [(left, MID, 13), (right, BOTTOM, 8)] {
                    line(dots, [0, base], [WIDTH - 1, base], 2);
                    for i in 0..8 {
                        let x = 3 + (f64::from(i) * (7.0 + 32.0 * spacing)).round() as usize;
                        if x >= WIDTH {
                            break;
                        }
                        let height = (15.0 * feedback.powi(i)).round() as usize;
                        line(dots, [x, base - height], [x, base], level);
                    }
                }
            }
            Self::Eq(bands) => {
                line(dots, [0, MID], [WIDTH - 1, MID], 2);
                curve(dots, 0, WIDTH, 13, |x| {
                    let db = bands
                        .iter()
                        .flatten()
                        .map(|[frequency, gain, q, kind]| {
                            let delta = (x - frequency) * 10.0;
                            match *kind as u8 {
                                0 => delta.min(0.0) * 12.0,
                                1 => gain / (1.0 + (delta * 6.0).exp()),
                                3 => gain / (1.0 + (-delta * 6.0).exp()),
                                4 => -delta.max(0.0) * 12.0,
                                _ => gain / (1.0 + (delta * q * 3.0).powi(2)),
                            }
                        })
                        .sum::<f64>();
                    0.5 + db / 60.0
                });
            }
            Self::Dedicated(ref preview) => preview.draw(dots),
            Self::Notes { notes, length } => {
                line(dots, [0, BOTTOM], [WIDTH - 1, BOTTOM], 2);
                for (i, value) in notes
                    .iter()
                    .enumerate()
                    .filter_map(|(i, note)| Some((i, (*note)?)))
                {
                    let start = 2 + i * 8;
                    let end = (start + 5 + (length * 25.0) as usize).min(WIDTH - 1);
                    for y in row(value)..=row(value) + 1 {
                        line(dots, [start, y], [end, y], 13);
                    }
                }
            }
        }
    }

    pub(super) fn draw_readback(&self, dots: &mut Dots, reading: &DisplayReadback) {
        match *reading {
            DisplayReadback::ForgeElapsed(_) => {}
            DisplayReadback::GainReduction(reduction) => {
                let height = usize::from(reduction).min(BOTTOM - TOP);
                for x in WIDTH - 3..WIDTH {
                    line(dots, [x, TOP], [x, TOP + height], 8);
                }
            }
            DisplayReadback::Spectrum(bands) => {
                let (filter, last) = match *self {
                    Self::Voice { filter, .. } => (filter, HALF),
                    Self::Tone { filter, .. } => (filter, WIDTH - 1),
                    _ => return,
                };
                for x in (0..=last).step_by(2) {
                    let band = f64::from(bands[x * bands.len() / (last + 1)]);
                    let db = band + filter.db(x as f64 / last as f64);
                    if db > -89.0 {
                        line(dots, [x, row(1.0 + db / 90.0)], [x, BOTTOM], 3);
                    }
                }
            }
            DisplayReadback::ReverbTail(levels) => {
                for (index, pair) in levels.windows(2).enumerate() {
                    if let [Some(a), Some(b)] = pair {
                        line(
                            dots,
                            [2 * index, row(f64::from(*a) / 37.0)],
                            [2 * index + 2, row(f64::from(*b) / 37.0)],
                            9,
                        );
                    }
                }
            }
            DisplayReadback::MidiNotes { input, output } => {
                for (pitch, x, level) in [(input, 112, 7), (output, 123, 15)] {
                    if let Some(pitch) = pitch {
                        let y = row(f64::from(pitch % 12) / 11.0);
                        line(dots, [x, y], [x + 4, y], level);
                    }
                }
            }
        }
    }
}

fn log_frequency(normalized: f64, low: f64, high: f64) -> f64 {
    frequency(low * (high / low).powf(normalized))
}

fn frequency(hz: f64) -> f64 {
    (hz.clamp(20.0, 20_000.0) / 20.0).log10() / 3.0
}

fn column(frequency: f64, last: usize) -> usize {
    (frequency.clamp(0.0, 1.0) * last as f64).round() as usize
}

fn dotted(dots: &mut Dots, x: usize, level: u8) {
    for y in (TOP..=BOTTOM).filter(|y| y % 2 == 0) {
        line(dots, [x, y], [x, y], level);
    }
}

fn row(value: f64) -> usize {
    BOTTOM - (value.clamp(0.0, 1.0) * (BOTTOM - TOP) as f64).round() as usize
}

fn curve(dots: &mut Dots, start: usize, end: usize, level: u8, sample: impl Fn(f64) -> f64) {
    let mut last = row(sample(0.0));
    for x in start + 1..end {
        let next = row(sample((x - start) as f64 / (end - start - 1) as f64));
        line(dots, [x - 1, last], [x, next], level);
        last = next;
    }
}

fn adsr(dots: &mut Dots, start: usize, end: usize, [attack, decay, sustain, release]: [f64; 4]) {
    let width = (end - start) as f64;
    let attack_end = start + (width * (0.04 + attack * 0.25)) as usize;
    let decay_end = attack_end + (width * (0.04 + decay * 0.25)) as usize;
    let release_start = end - (width * (0.04 + release * 0.31)) as usize;
    let points = [
        [start, BOTTOM],
        [attack_end, TOP],
        [decay_end, row(sustain)],
        [release_start.max(decay_end), row(sustain)],
        [end, BOTTOM],
    ];
    for pair in points.windows(2) {
        let [[x0, y0], [x1, y1]] = [pair[0], pair[1]];
        for x in x0..x1 {
            shade(dots, x, (y0 * (x1 - x) + y1 * (x - x0)) / (x1 - x0));
        }
        line(dots, pair[0], pair[1], 13);
    }
}

/// Fill a column under a curve (Widgets.cs, `Fill`). Brighter marks and live bars stay.
fn shade(dots: &mut Dots, x: usize, y: usize) {
    for y in y + 1..=BOTTOM {
        dots[y * WIDTH + x] = dots[y * WIDTH + x].max(2);
    }
}

fn line(dots: &mut Dots, [x0, y0]: [usize; 2], [x1, y1]: [usize; 2], level: u8) {
    let steps = x0.abs_diff(x1).max(y0.abs_diff(y1)).max(1);
    for step in 0..=steps {
        let x = (x0 * (steps - step) + x1 * step + steps / 2) / steps;
        let y = (y0 * (steps - step) + y1 * step + steps / 2) / steps;
        dots[y * WIDTH + x] = dots[y * WIDTH + x].max(level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_filter_and_its_envelope_are_filled_under_their_lines() {
        // Widgets.FilterResponse and Widgets.Adsr light level 2 below each column's line.
        let filter = Response {
            cutoff: 0.6,
            resonance: 0.2,
            mode: 0,
            steep: false,
        };
        let envelope = [0.2, 0.3, 0.5, 0.4];
        for (picture, dimmest) in [
            (Picture::Voice { filter, envelope }, 13),
            (Picture::VoltFilter { filter, envelope }, 9),
            (Picture::Tone { filter, gain: 1.0 }, 13),
            (Picture::Envelope(envelope), 13),
        ] {
            let mut dots = [0; WIDTH * HEIGHT];
            picture.draw(&mut dots);
            for x in 0..WIDTH {
                let column: Vec<_> = (TOP..=BOTTOM).map(|y| dots[y * WIDTH + x]).collect();
                // The divider and the gaps around it hold no curve.
                let Some(line) = column.iter().rposition(|&level| level >= dimmest) else {
                    assert!((HALF + 1..81).contains(&x), "column {x} has no line");
                    continue;
                };
                assert!(column[line..].iter().all(|&level| level >= 2), "column {x}");
            }
        }
    }
}
