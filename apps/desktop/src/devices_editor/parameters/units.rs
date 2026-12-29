// SPDX-License-Identifier: AGPL-3.0-only
// Effect mappings follow Nota's device cards at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::mixer::parse_parameter_quantity;

pub(in crate::devices_editor) const BEATS: [&str; 13] = [
    "1/32", "1/16T", "1/16", "1/8T", "3/32", "1/8", "1/4", "3/8", "1/2", "5/8", "3/4", "7/8", "1/1",
];

pub(in crate::devices_editor) const WOW_SYNC_NAMES: [&str; 6] =
    ["4 bars", "2 bars", "1 bar", "1/2", "1/4", "1/8"];
pub(in crate::devices_editor) const CRUSH_DEFAULT_RATE: f64 = 44_100.0;

pub(in crate::devices_editor) fn crush_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate * 0.48 > 500. {
        rate
    } else {
        CRUSH_DEFAULT_RATE
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::devices_editor) enum Quantity {
    Consort(crate::devices_editor::consort::units::Scale),
    Keys(crate::devices_editor::keys::Scale),
    Compressor(usize),
    Native(&'static str, usize),
    Operator(super::super::operator::units::Scale),
    Card(super::super::fields::Unit),
    Linear(f64, f64, &'static str, usize),
    PercentOr(&'static str, f64),
    Whole(f64, f64, &'static str),
    Log(f64, f64, &'static str, usize),
    ChorusHpf,
    PhaserDepth,
    Square(f64, &'static str),
    FilterHold,
    FilterSmooth,
    AboveRatio,
    BelowRatio,
    SignedHz,
    GateFloor,
    DelayGain { dry: bool },
    DelayCut(f64, f64, bool),
    DelayHold,
    VelocityCurve,
    Choices(&'static [&'static str]),
    Sixteenths { wrap: bool },
}

// Percentages that read as a word up to a small raw value.
/// AutoFilterDeviceBody.cs:566 and 580.
pub(in crate::devices_editor) const FILTER_DRIVE: Quantity = Quantity::PercentOr("off", 0.001);
/// ForgeDeviceBody.cs:99.
pub(in crate::devices_editor) const FORGE_FEEDBACK: Quantity = Quantity::PercentOr("—", 0.005);

impl Quantity {
    // Compressor parameters are stored in engineering units. Its knobs and edit
    // fields share a normalized position so typed, recorded and dragged values agree.
    pub(in crate::devices_editor) fn position(self, value: f64) -> f64 {
        let Self::Compressor(index) = self else {
            return value;
        };
        let info = &ndms_effects::builtin_parameters(1).unwrap()[index];
        let (lo, hi) = (f64::from(info.minimum), f64::from(info.maximum));
        match index {
            1..=3 | 13 | 14 | 18 => (value.clamp(lo, hi) / lo).ln() / (hi / lo).ln(),
            17 => (value / hi).clamp(0., 1.).sqrt(),
            11 if value >= 47.5 => 0.,
            11 => ((48. - value) / 47.).clamp(0., 1.),
            _ => ((value - lo) / (hi - lo)).clamp(0., 1.),
        }
    }

    pub(in crate::devices_editor) fn parameter(self, position: f64) -> f64 {
        let Self::Compressor(index) = self else {
            return position;
        };
        let info = &ndms_effects::builtin_parameters(1).unwrap()[index];
        let (lo, hi) = (f64::from(info.minimum), f64::from(info.maximum));
        match index {
            1..=3 | 13 | 14 | 18 => lo * (hi / lo).powf(position),
            17 => hi * position * position,
            11 if position <= 0.005 => 48.,
            11 => 48. - 47. * position,
            _ => lo + position * (hi - lo),
        }
    }

    fn compressor_display(index: usize) -> Self {
        match index {
            1 => Self::Native("ratio", 1),
            2 | 3 | 7 | 17 => Self::Native("ms", 1),
            6 => Self::Native("%", 0),
            13 | 14 => Self::Native("Hz", 0),
            18 => Self::Native("", 2),
            _ => Self::Native("dB", 1),
        }
    }

    pub(in crate::devices_editor) fn effect(kind: i32, index: usize, rate: f64) -> Option<Self> {
        use Quantity::*;
        Some(match (kind, index) {
            (2, 0) => Log(0.2, 12., "s", 2),
            (2, 2) => Linear(0., 200., "ms", 1),
            (2, 5) | (26, 1) => Log(20., 1000., "Hz", 0),
            (2, 6) => Log(1000., 20000., "Hz", 0),
            (3, 1 | 2) => Linear(0., 2000., "ms", 1),
            (3, 6 | 10 | 12 | 15) => Linear(0., 100., "%", 0),
            (3, 7) => Linear(0., 50., "ms", 0),
            (3, 9) => Log(0.05, 8., "Hz", 2),
            (3, 13 | 14) => DelayGain { dry: index == 14 },
            (3, 20) => Linear(0., 200., "%", 0),
            (3, 21) => DelayCut(30., 500., false),
            (3, 16) => DelayCut(20., 2000., false),
            (3, 17) => DelayCut(200., 20000., true),
            (26, 2) => Log(2000., 20000., "Hz", 0),
            (20, 7 | 8) => Linear(0., 100., "%", 1),
            (20, 16) => Log(0.2, 20., "s", 2),
            (20, 19) => Log(500., 18000., "Hz", 0),
            (20, 32) => Log(20., 2000., "Hz", 0),
            (20, 33 | 34) => Linear(-18., 18., "dB", 1),
            (20, 35) => Log(1000., 20000., "Hz", 0),
            (19, 0) => Linear(-70., 0., "dB", 1),
            (19, 1) => Linear(0., 24., "dB", 1),
            (19, 2) => Log(0.01, 100., "ms", 2),
            (19, 3) => Log(0.1, 500., "ms", 2),
            (19, 4) => Log(1., 2000., "ms", 1),
            (19, 5) => GateFloor,
            (19, 8) => Log(20., 2000., "Hz", 0),
            (19, 9) => Log(200., 20000., "Hz", 0),
            (9, 1 | 3 | 5) | (29, 2 | 3) => Linear(0., 100., "%", 0),
            (8, 16) => Log(0.1, 4., "Hz", 2),
            (8, 17) => Log(2., 20., "Hz", 2),
            (9, 0) => Log(0.01, 40., "Hz", 2),
            (9, 4) => Whole(0., 360., "°"),
            (11, 3) => Choices(&["off", "1", "2", "3", "4", "5", "6"]),
            (11, 4 | 7 | 9 | 14) => Linear(0., 100., "%", 0),
            (11, 6) => Linear(-12., 12., "st", 1),
            (11, 8) => Linear(-12., 12., "dB", 1),
            (11, 1 | 5) => Sixteenths { wrap: index == 1 },
            (11, 11) => Log(50., 18000., "Hz", 0),
            (11, 12) => Linear(0.5, 3.5, "oct", 1),
            (23..=25, 0) => Log(0.02, 8., "Hz", 2),
            (23, 1) => Log(0.1, 8., "ms", 2),
            (23, 2) | (23 | 24, 4) => Linear(0., 100., "%", 0),
            (24, 1) => Log(50., 5000., "Hz", 0),
            (24, 2) => PhaserDepth,
            (23 | 24, 3) => Whole(-95., 95., "%"),
            (23 | 24, 8) | (25, 4) => Whole(0., 180., "°"),
            (25, 5) => ChorusHpf,
            (25, 6 | 9 | 10) => Whole(0., 100., "%"),
            (25, 7) => Whole(-90., 90., "%"),
            (25, 8) => Whole(0., 200., "%"),
            (6, 11) | (8, 1 | 3..=8) | (27, 2 | 3 | 7 | 21) => Linear(0., 100., "%", 0),
            (6, 12) => Linear(-75., -20., "dB", 1),
            (6, 14) => Log(200., 2000., "Hz", 0),
            (6, 15) => Log(1., 30., "cm", 1),
            (6, 17) => Log(20., 300., "Hz", 0),
            (6, 18) => Log(2000., 20_000., "Hz", 0),
            (8, 19) => Log(20., 2000., "Hz", 0),
            (7, 0) => Log(30., 18000., "Hz", 0),
            (7, 1 | 4 | 9 | 12 | 14) => Linear(0., 100., "%", 0),
            (7, 13) => FILTER_DRIVE,
            (7, 5) => Linear(-100., 100., "%", 0),
            (7, 6) => Log(0.1, 500., "ms", 2),
            (7, 7) => Log(1., 2000., "ms", 1),
            (7, 10) => Log(0.01, 40., "Hz", 2),
            (7, 17) => Linear(-24., 24., "dB", 1),
            (7, 20) => Linear(0., 180., "°", 0),
            (7, 22) => FilterHold,
            (7, 23) => FilterSmooth,
            (7, 24) => Linear(0., 360., "°", 0),
            (10, 2 | 5 | 10 | 15) | (12, 3..=5 | 7) | (30, 23 | 32) => Linear(0., 100., "%", 0),
            (10, 3) => Log(2., 300., "ms", 1),
            (10, 4) => Linear(-12., 12., "st", 0),
            (10, 6) => Linear(1., 12., "st", 0),
            (10, 11) | (30, 2) => Linear(-100., 100., "ct", 0),
            (10, 12) | (30, 19) => Linear(-100., 100., "%", 0),
            (10, 0) => Choices(&[
                "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
            ]),
            (10, 1) => Choices(&["Chromatic", "Major", "Minor", "Penta Maj", "Penta Min"]),
            (10, 8) => Choices(&["Auto", "Manual", "MIDI"]),
            (10, 13 | 14) => Linear(24., 96., "", 0),
            (10, 30) => Choices(&["Note", "Scale"]),
            (10, 33) => Log(5., 800., "ms", 1),
            (10, 34) => Linear(0., 6., "st", 1),
            (12, 0) => Linear(1., 24., "bit", 1),
            (12, 1) => Log(500., crush_rate(rate) * 0.48, "Hz", 0),
            (12, 6) => Log(200., 20_000., "Hz", 0),
            (8, 9 | 11 | 12) | (12, 9) | (18, 3) => Linear(-12., 12., "dB", 1),
            (12, 10) => Linear(-12., 24., "dB", 1),
            (17, 0) => Linear(0., 30., "dB", 1),
            (18, 0) => Linear(-36., 0., "LUFS", 1),
            (18, 1) => Choices(&["Momentary", "Short-term", "Integrated"]),
            (18, 4) => Choices(&["Fast", "Slow"]),
            (18, 5) => Log(0.4, 10., "s", 1),
            (18, 6) => Linear(0., 24., "dB", 1),
            (18, 8) => Linear(-6., 0., "dBTP", 1),
            (18, 9) => Linear(-24., 24., "dB", 1),
            (27, 4) => Log(20., 1000., "ms", 0),
            (27, 5) => Log(40., 2000., "Hz", 0),
            (27, 6) => Log(1000., 20_000., "Hz", 0),
            (27, 8) => Linear(-24., 12., "dB", 1),
            (27, 23) => Linear(-80., 0., "dBFS", 1),
            (27, 29 | 30) => Linear(-100., 100., "ct", 2),
            (21, 3 | 4) => Log(20., 20_000., "Hz", 0),
            (21, 13..52) => match (index - 13) % 13 {
                0 => Linear(-60., 0., "dB", 1),
                1 => AboveRatio,
                2 | 8 => Log(0.1, 300., "ms", 2),
                3 | 9 => Log(5., 3000., "ms", 1),
                4 => Linear(-24., 24., "dB", 1),
                6 => Linear(-80., 0., "dB", 1),
                7 => BelowRatio,
                10 => Linear(0., 48., "dB", 1),
                11 => Linear(0., 24., "dB", 1),
                _ => return None,
            },
            (30, 1) => Linear(-24., 24., "st", 0),
            (30, 3 | 29) => SignedHz,
            (30, 4) => Linear(-10., 10., "Hz", 2),
            (30, 6) => Linear(10., 110., "ms", 1),
            (30, 9) => Log(1., 2000., "ms", 1),
            (30, 10 | 16) => Choices(&BEATS),
            (30, 11) => Linear(0., 98., "%", 0),
            (30, 12) => Log(100., 22_000., "Hz", 0),
            (30, 15) => Log(0.01, 40., "Hz", 2),
            (30, 17) => Linear(0., 24., "st", 1),
            (30, 18) => Square(10_000., "Hz"),
            (30, 21 | 24) => Linear(0., 360., "°", 0),
            (30, 22) => Linear(0., 50., "%", 0),
            (30, 26) => Log(0.1, 1000., "ms", 2),
            (30, 27) => Log(1., 10_000., "ms", 1),
            (30, 28) => Linear(-24., 24., "st", 1),
            (30, 31) => Linear(0., 30., "dB", 1),
            (30, 34) => Square(2000., "ms"),
            (30, 35) => Linear(0., 24., "st", 0),
            _ => return None,
        })
    }

    pub(in crate::devices_editor) fn format(self, raw: f64) -> String {
        let raw = if matches!(self, Self::Native(..)) {
            raw
        } else {
            raw.clamp(0., 1.)
        };
        let (value, unit, places) = match self {
            Self::Consort(scale) => return scale.format(raw),
            Self::Keys(scale) => return scale.format(raw),
            Self::Compressor(index) => {
                let value = self.parameter(raw);
                return match index {
                    7 if value < 0.05 => "off".into(),
                    11 if value >= 47.5 => "off".into(),
                    13 if value <= 20.5 => "off".into(),
                    14 if value >= 19999. => "off".into(),
                    17 if value < 0.5 => "off".into(),
                    1 if value >= 9.95 || (value - value.round()).abs() < 0.05 => {
                        format!("{value:.0}:1")
                    }
                    2 | 3 | 17 if value >= 100. => format!("{value:.0} ms"),
                    13 | 14 if value >= 1000. => format!("{:.1} kHz", value / 1000.),
                    4 | 16 if value > 0. => format!("+{value:.1} dB"),
                    11 => format!("{value:.0} dB"),
                    _ => Self::compressor_display(index).format(value),
                };
            }
            Self::Native("ratio", p) => return format!("{raw:.p$}:1"),
            Self::Native(u, p) => (raw, u, p),
            Self::Operator(scale) => return scale.format(raw),
            Self::Card(unit) => return unit.format(raw),
            Self::Linear(lo, hi, u, p) => (lo + raw * (hi - lo), u, p),
            Self::PercentOr(word, zero) if raw <= zero => return word.into(),
            Self::PercentOr(..) => (raw * 100., "%", 0),
            Self::Whole(lo, hi, u) => (lo + raw * (hi - lo), u, 0),
            Self::PhaserDepth => return format!("±{:.1} oct", raw * 3.),
            Self::ChorusHpf if (raw as f32) < 0.01 => return "Off".into(),
            Self::ChorusHpf => (20. * 100_f64.powf(raw), "Hz", 0),
            Self::Log(lo, hi, u, p) => (lo * (hi / lo).powf(raw), u, p),
            Self::Square(max, u) => (max * raw * raw, u, 2),
            Self::VelocityCurve => {
                let amount = ((raw - 0.5) * 200.).round_ties_even() as i32;
                return match amount.cmp(&0) {
                    std::cmp::Ordering::Equal => "0 linear".to_owned(),
                    std::cmp::Ordering::Greater => format!("+{amount} hard"),
                    std::cmp::Ordering::Less => format!("{amount} soft"),
                };
            }
            Self::DelayHold => return "HOLD".into(),
            Self::DelayCut(lo, hi, off_high) => {
                if (off_high && raw >= 0.999) || (!off_high && raw <= 0.001) {
                    return "off".into();
                }
                let hz = lo * (hi / lo).powf(raw);
                if hz >= 1000. {
                    return format!("{:.1} kHz", hz / 1000.);
                }
                (hz, "Hz", 0)
            }
            Self::DelayGain { dry } => {
                let gain = 2. * if dry { raw * raw } else { raw };
                if gain <= if dry { 1e-5 } else { 0.001 } {
                    return "−∞ dB".to_owned();
                }
                (20. * gain.log10(), "dB", 1)
            }
            Self::GateFloor if raw <= 0.001 => return "−∞ dB".to_owned(),
            Self::GateFloor => (raw * 70. - 70., "dB", 1),
            Self::FilterHold if raw as f32 >= 0.995 => return "∞".into(),
            Self::FilterHold => (400. * raw * raw, "ms", 2),
            Self::FilterSmooth if raw <= 0.001 => return "off".into(),
            Self::FilterSmooth => (120. * raw * raw, "ms", 2),
            Self::AboveRatio if raw >= 0.999 => return "∞:1".into(),
            Self::AboveRatio => {
                let ratio = 1. / (1. - raw);
                return if ratio < 10. {
                    format!("{ratio:.2}:1")
                } else {
                    format!("{ratio:.0}:1")
                };
            }
            Self::BelowRatio => {
                let ratio = 4f64.powf(2. * raw - 1.);
                return if (ratio - 1.).abs() < 0.01 {
                    "1:1".into()
                } else if ratio < 1. {
                    format!("↑ {:.2}:1", ratio.recip())
                } else {
                    format!("{ratio:.2}:1")
                };
            }
            Self::SignedHz => {
                let signed = raw * 2. - 1.;
                (10_000. * signed * signed.abs(), "Hz", 2)
            }
            Self::Choices(items) => {
                return items[((items.len() - 1) as f64 * raw).round() as usize].to_owned();
            }
            Self::Sixteenths { wrap } => {
                let n = (16. * raw).round() as usize;
                return format!("{}/16", if wrap { n % 16 } else { n });
            }
        };
        let space = if matches!(unit, "" | "%" | "°") {
            ""
        } else {
            " "
        };
        let places = if matches!(unit, "st" | "Hz") && value.fract().abs() < 1e-5 {
            0
        } else {
            places
        };
        format!("{value:.places$}{space}{unit}")
    }

    pub(in crate::devices_editor) fn parse(self, text: &str) -> Option<f64> {
        let unit = match self {
            Self::Consort(scale) => return scale.parse(text),
            Self::Keys(scale) => return scale.parse(text),
            Self::Compressor(index) => {
                if text.trim().eq_ignore_ascii_case("off") {
                    return match index {
                        7 | 11 | 13 | 17 => Some(0.),
                        14 => Some(1.),
                        _ => None,
                    };
                }
                return Some(self.position(Self::compressor_display(index).parse(text)?));
            }
            Self::Native(u, _)
            | Self::Linear(_, _, u, _)
            | Self::Whole(_, _, u)
            | Self::Log(_, _, u, _)
            | Self::Square(_, u) => u,
            Self::PercentOr(word, _) if text.trim().eq_ignore_ascii_case(word) => return Some(0.),
            Self::PercentOr(..) => return Self::Linear(0., 100., "%", 0).parse(text),
            Self::ChorusHpf => {
                if text.trim().eq_ignore_ascii_case("off") {
                    return Some(0.);
                }
                let hz = parse_parameter_quantity(text, "hz")?;
                return Some(if hz <= 0. {
                    0.
                } else {
                    (hz / 20.).log(100.).clamp(0.01, 1.)
                });
            }
            Self::PhaserDepth => {
                let depth = parse_parameter_quantity(text.trim().trim_start_matches('±'), "oct")?;
                return Some((depth / 3.).clamp(0., 1.));
            }
            Self::VelocityCurve => {
                let text = text.trim().to_ascii_lowercase();
                let number = text
                    .strip_suffix("soft")
                    .or_else(|| text.strip_suffix("hard"))
                    .or_else(|| text.strip_suffix("linear"))
                    .unwrap_or(&text);
                let value = parse_parameter_quantity(number, "")?.round_ties_even();
                if (text.ends_with("soft") && value >= 0.)
                    || (text.ends_with("hard") && value <= 0.)
                    || (text.ends_with("linear") && value != 0.)
                {
                    return None;
                }
                return Some((0.5 + value / 200.).clamp(0., 1.));
            }
            Self::DelayHold => return Self::Linear(0., 100., "%", 0).parse(text),
            Self::DelayCut(lo, hi, off_high) => {
                if text.trim().eq_ignore_ascii_case("off") {
                    return Some(f64::from(off_high));
                }
                return Self::Log(lo, hi, "Hz", 0).parse(text);
            }
            Self::GateFloor | Self::DelayGain { .. } => {
                if matches!(
                    text.trim()
                        .to_lowercase()
                        .replace(' ', "")
                        .replace('−', "-")
                        .as_str(),
                    "-∞db" | "-∞"
                ) {
                    return Some(0.);
                }
                "dB"
            }
            Self::Operator(scale) => return scale.parse(text),
            Self::Card(unit) => return unit.parse(text),
            Self::FilterHold if matches!(text.trim(), "∞" | "inf") => return Some(1.),
            Self::FilterSmooth if text.trim().eq_ignore_ascii_case("off") => return Some(0.),
            Self::FilterHold | Self::FilterSmooth => "ms",
            Self::AboveRatio | Self::BelowRatio => return self.parse_ratio(text),
            Self::SignedHz => "Hz",
            Self::Sixteenths { .. } => {
                return Some((parse_parameter_quantity(text, "/16")?.round() / 16.).clamp(0., 1.));
            }
            Self::Choices(items) => {
                return items
                    .iter()
                    .position(|b| b.eq_ignore_ascii_case(text.trim()))
                    .map(|i| i as f64 / (items.len() - 1) as f64);
            }
        };
        let text = text
            .trim()
            .to_ascii_lowercase()
            .replace("bits", "bit")
            .replace("deg", "°")
            .replace('¢', "ct");
        let value = parse_parameter_quantity(&text, &unit.to_ascii_lowercase())?;
        let raw = match self {
            Self::DelayGain { dry } => {
                let gain = 0.5 * 10_f64.powf(value / 20.);
                if dry { gain.sqrt() } else { gain }
            }
            Self::GateFloor => (value + 70.) / 70.,
            Self::Native(..) => return Some(value),
            Self::Linear(lo, hi, "st", 0) => (value.round() - lo) / (hi - lo),
            Self::Linear(lo, hi, _, _) | Self::Whole(lo, hi, _) => (value - lo) / (hi - lo),
            Self::Log(lo, hi, _, _) => (value.max(lo) / lo).ln() / (hi / lo).ln(),
            Self::Square(max, _) => (value.max(0.) / max).sqrt(),
            Self::FilterHold => (value.max(0.) / 400.).sqrt(),
            Self::FilterSmooth => (value.max(0.) / 120.).sqrt(),
            Self::SignedHz => 0.5 + 0.5 * value.signum() * (value.abs() / 10_000.).sqrt(),
            Self::Consort(_)
            | Self::Operator(_)
            | Self::Card(_)
            | Self::Keys(_)
            | Self::DelayCut(..)
            | Self::DelayHold
            | Self::PercentOr(..)
            | Self::Compressor(_)
            | Self::VelocityCurve
            | Self::PhaserDepth
            | Self::ChorusHpf
            | Self::AboveRatio
            | Self::BelowRatio
            | Self::Choices(_)
            | Self::Sixteenths { .. } => {
                unreachable!()
            }
        };
        raw.is_finite().then(|| raw.clamp(0., 1.))
    }
    fn parse_ratio(self, text: &str) -> Option<f64> {
        let text = text.trim();
        let up = text.strip_prefix('↑');
        let ratio = up.unwrap_or(text);
        let (n, d) = ratio.split_once(':').unwrap_or((ratio, "1"));
        let positive = |s: &str| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.)
        };
        let denominator = positive(d)?;
        if matches!(self, Self::AboveRatio) && up.is_none() && n.trim() == "∞" {
            return Some(1.);
        }
        let ratio = positive(n)? / denominator;
        let raw = match self {
            Self::AboveRatio if up.is_none() && ratio >= 1. => 1. - ratio.recip(),
            Self::BelowRatio => {
                let ratio = if up.is_some() { ratio.recip() } else { ratio };
                0.5 + 0.25 * ratio.log2()
            }
            _ => return None,
        };
        raw.is_finite().then(|| raw.clamp(0., 1.))
    }

    pub(in crate::devices_editor) fn snap(self, value: f64) -> f64 {
        match self {
            Self::Consort(crate::devices_editor::consort::units::Scale::Feet) => {
                (value * 4.).round() / 4.
            }
            Self::Choices(items) => {
                let n = (items.len() - 1) as f64;
                (value * n).round() / n
            }
            Self::Sixteenths { .. } => (value * 16.).round() / 16.,
            Self::Operator(scale) => scale.snap(value),
            Self::Card(unit) => unit.snap(value),
            Self::ChorusHpf => (value * 200.).round_ties_even() / 200.,
            Self::Whole(lo, hi, _) => ((lo + value * (hi - lo)).round_ties_even() - lo) / (hi - lo),
            Self::Linear(lo, hi, "st", 0) => (value * (hi - lo)).round() / (hi - lo),
            _ => value,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prism_ratio_fields_accept_upward_compression_and_limiting() {
        for (index, input, expected) in [
            (14, "∞ : 1", 1.),
            (27, "4:1", 0.75),
            (40, "2", 0.5),
            (20, "↑ 2:1", 0.25),
            (33, "1:4", 0.),
            (46, "1:1", 0.5),
            (46, "4:1", 1.),
        ] {
            let q = Quantity::effect(21, index, 48_000.).unwrap();
            assert_eq!(q.parse(input), Some(expected));
            assert_eq!(q.parse(&q.format(expected)), Some(expected));
            for bad in ["NaN", "∞:0", "4:0", "0:1", "-2", "4:1:1", "2 dB", "inf"] {
                assert_eq!(q.parse(bad), None);
            }
        }
    }

    #[test]
    fn scaled_effect_inputs_accept_only_their_own_units_and_round_trip() {
        for (kind, index, text, expected) in [
            (12, 1, "21.168 kHz", 1.0),
            (12, 6, "2k", 0.5),
            (12, 9, "−6 dB", 0.25),
            (12, 10, "15 dB", 0.75),
            (30, 3, "-2.5 kHz", 0.25),
            (30, 18, "2.5 kHz", 0.5),
            (30, 22, "25%", 0.5),
            (30, 26, "10 ms", 0.5),
            (30, 27, "0.1 s", 0.5),
            (30, 28, "-6 st", 0.375),
            (30, 34, "0.5 s", 0.5),
            (10, 11, "50 ¢", 0.75),
            (18, 1, "Short-term", 0.5),
            (18, 1, "Integrated", 1.0),
            (18, 4, "Fast", 0.0),
            (18, 4, "Slow", 1.0),
            (18, 5, "2 s", 0.5),
        ] {
            let unit = Quantity::effect(kind, index, 44_100.).unwrap();
            let value = unit.parse(text).unwrap();
            assert!((value - expected).abs() < 1e-7, "{text} {value}");
            assert!((unit.parse(&unit.format(value)).unwrap() - value).abs() < 1e-7);
            for invalid in ["NaN", "inf", "3/0", "4 watts"] {
                assert_eq!(unit.parse(invalid), None);
            }
        }
    }

    #[test]
    fn modulation_units_match_the_free_clocks_and_voice_ranges() {
        for (kind, index, raw, label) in [
            (9, 0, 0., "0.01 Hz"),
            (9, 0, 1., "40 Hz"),
            (9, 3, 0.31, "31%"),
            (9, 4, 0.75, "270°"),
            (23, 0, 0., "0.02 Hz"),
            (23, 2, 0.8, "80%"),
            (24, 0, 1., "8 Hz"),
            (24, 2, 0.5, "±1.5 oct"),
            (24, 8, 0.5, "90°"),
            (25, 0, 0.5, "0.40 Hz"),
            (25, 4, 0.75, "135°"),
            (25, 5, 0., "Off"),
            (25, 5, 0.5, "200 Hz"),
            (25, 5, 1., "2000 Hz"),
            (25, 7, 0.25, "-45%"),
            (25, 8, 0.75, "150%"),
            (25, 9, 0.85, "85%"),
        ] {
            let unit = Quantity::effect(kind, index, 48_000.).unwrap();
            assert_eq!(unit.format(raw), label);
            assert!((unit.parse(label).unwrap() - raw).abs() < 1e-6, "{label}");
            assert_eq!(unit.parse("12 dB"), None);
        }
        let hp = Quantity::effect(25, 5, 48_000.).unwrap();
        assert_eq!(hp.format(0.009), "Off");
        assert_eq!(hp.format(f64::from(0.01_f32)), "21 Hz");
        assert_eq!(hp.parse("0 Hz"), Some(0.));
        assert_eq!(hp.parse("20 Hz"), Some(0.01));
        assert_eq!(hp.parse("2 kHz"), Some(1.));
        assert_eq!(hp.snap(0.508), 0.51);
    }
}
