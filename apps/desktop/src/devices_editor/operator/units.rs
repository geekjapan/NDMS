// SPDX-License-Identifier: AGPL-3.0-only
// OperatorInstrumentCard and OperatorSynth parameter layout, Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::borrow::Cow;

use crate::mixer::parse_parameter_quantity as number;
use ndms_instruments::OPERATOR_RATIOS;

use super::NAMES;

pub(super) const WAVES: &[&str] = &["Sin", "Tri", "Saw", "Sqr"];
pub(super) const FILTERS: &[&str] = &["LP", "HP", "BP"];
pub(super) const SHAPES: &[&str] = &["Lin", "Exp"];

#[derive(Clone, Copy, PartialEq)]
pub(in crate::devices_editor) enum Scale {
    Ratio,
    Fine,
    Semi,
    Level,
    Time(f64, f64),
    Glide,
    Frequency,
    Percent,
    Depth,
    Curve,
    Choice(&'static [&'static str]),
    Algorithm,
    Bend(f64),
    Range,
}

pub(in crate::devices_editor) fn definition(
    index: usize,
    range: f64,
) -> (Cow<'static, str>, Scale) {
    use Scale::*;
    let op =
        |i: usize, (name, unit): (&str, Scale)| (Cow::Owned(format!("{} {name}", NAMES[i])), unit);
    let (name, unit) = match index {
        0 => ("Algorithm", Algorithm),
        1 => ("Feedback", Percent),
        2..=33 => {
            let fields = [
                ("Coarse", Ratio),
                ("Fine", Fine),
                ("Level", Level),
                ("Wave", Choice(WAVES)),
                ("Attack", Time(1., 4000.)),
                ("Decay", Time(2., 6000.)),
                ("Sustain", Level),
                ("Release", Time(2., 8000.)),
            ];
            return op((index - 2) / 8, fields[(index - 2) % 8]);
        }
        34 => ("Filter Type", Choice(FILTERS)),
        35 => ("Filter Freq", Frequency),
        36 => ("Filter Reso", Percent),
        37 => ("Volume", Percent),
        38 => ("FM Depth", Depth),
        39 => ("Glide", Glide),
        40 => ("Vel to FM", Percent),
        41 => ("Key to Level", Percent),
        42 => ("Mono", Choice(&["Poly", "Mono"])),
        43 => ("Pitch Bend", Bend(range)),
        44 => ("Bend Range", Range),
        45 => ("Mod Wheel", Percent),
        46 => ("Filter Key Track", Percent),
        47 => ("Vel to Level", Percent),
        48..=59 => {
            let fields = [
                ("Decay Curve", Curve),
                ("Release Curve", Curve),
                ("Env Exp", Choice(SHAPES)),
            ];
            return op((index - 48) / 3, fields[(index - 48) % 3]);
        }
        60..=63 => return op(index - 60, ("Semi", Semi)),
        _ => unreachable!("Operator has 64 parameters"),
    };
    (Cow::Borrowed(name), unit)
}

pub(super) fn step(value: f64, max: usize) -> usize {
    (value as f32 * max as f32).round() as usize
}

pub(in crate::devices_editor) fn bend_range(value: f64) -> f64 {
    (1. + value * 11.).round()
}

impl Scale {
    pub(in crate::devices_editor) fn format(self, value: f64) -> String {
        let signed = |n: f64| {
            if n.round() == 0. {
                "0".into()
            } else {
                format!("{:+.0}", n.round()).replace('-', "−")
            }
        };
        match self {
            Self::Ratio => format!("×{}", OPERATOR_RATIOS[step(value, 15)]),
            Self::Fine => format!("{} c", signed((value - 0.5) * 96.)),
            Self::Semi => signed((value - 0.5) * 24.),
            Self::Level if value as f32 <= 1e-3 => "−∞ dB".into(),
            Self::Level => format!("{:.1} dB", 20. * value.log10()).replace('-', "−"),
            Self::Time(lo, hi) => {
                let ms = lo * (hi / lo).powf(value);
                if ms < 999.5 {
                    format!("{ms:.0} ms")
                } else {
                    format!("{:.2} s", ms / 1000.)
                }
            }
            Self::Glide if value <= 1e-4 => "off".into(),
            Self::Glide => Self::Time(5., 1200.).format(value),
            Self::Frequency => {
                let hz = 60. * 300_f64.powf(value);
                if hz < 999.5 {
                    format!("{hz:.0} Hz")
                } else if hz < 9950. {
                    format!("{:.1} kHz", hz / 1000.)
                } else {
                    format!("{:.0} kHz", hz / 1000.)
                }
            }
            Self::Percent => format!("{:.0}%", value * 100.),
            Self::Depth => format!("{:.0}%", value * 200.),
            Self::Curve => format!("{}%", signed((value - 0.5) * 200.)),
            Self::Choice(labels) => labels[step(value, labels.len() - 1)].into(),
            Self::Algorithm => (step(value, 10) + 1).to_string(),
            Self::Bend(range) => format!("{:+.1} st", (value - 0.5) * 2. * range).replace('-', "−"),
            Self::Range => format!("±{:.0} st", bend_range(value)),
        }
    }

    pub(in crate::devices_editor) fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim();
        let raw = match self {
            Self::Ratio => {
                let ratio = number(text.trim_start_matches(['x', 'X', '×']), "ratio")?;
                OPERATOR_RATIOS.iter().position(|v| *v == ratio)? as f64 / 15.
            }
            Self::Fine => number(text.trim_end_matches(['c', '¢']), "ct")? / 96. + 0.5,
            Self::Semi => number(text, "st")?.round() / 24. + 0.5,
            Self::Level => {
                let db = text.to_lowercase().replace('−', "-");
                if matches!(db.trim_end_matches("db").trim(), "-∞" | "-inf") {
                    return Some(0.);
                }
                10_f64.powf(number(&db, "db")?.min(0.) / 20.)
            }
            Self::Time(lo, hi) => (number(text, "ms")?.max(lo) / lo).ln() / (hi / lo).ln(),
            Self::Glide if text.eq_ignore_ascii_case("off") => 0.,
            Self::Glide => return Self::Time(5., 1200.).parse(text),
            Self::Frequency => (number(text, "hz")?.max(60.) / 60.).ln() / 300_f64.ln(),
            Self::Percent => number(text, "%")? / 100.,
            Self::Depth => number(text, "%")? / 200.,
            Self::Curve => number(text, "%")? / 200. + 0.5,
            Self::Choice(labels) => {
                labels.iter().position(|v| v.eq_ignore_ascii_case(text))? as f64
                    / (labels.len() - 1) as f64
            }
            Self::Algorithm => (number(text, "")?.round() - 1.) / 10.,
            Self::Bend(range) => number(text, "st")? / (2. * range) + 0.5,
            Self::Range => (number(text.trim_start_matches('±'), "st")?.round() - 1.) / 11.,
        };
        raw.is_finite().then(|| raw.clamp(0., 1.))
    }

    pub(in crate::devices_editor) fn snap(self, value: f64) -> f64 {
        let steps = match self {
            Self::Ratio => 15,
            Self::Choice(labels) => labels.len() - 1,
            Self::Algorithm => 10,
            Self::Range => return (bend_range(value) - 1.) / 11.,
            Self::Semi => return ((value - 0.5) * 24.).round() / 24. + 0.5,
            _ => return value,
        };
        step(value, steps) as f64 / steps as f64
    }
}
