// SPDX-License-Identifier: AGPL-3.0-only
// Effect mappings follow Nota's device cards at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::mixer::parse_parameter_quantity;

pub(in crate::devices_editor) const BEATS: [&str; 13] = [
    "1/32", "1/16T", "1/16", "1/8T", "3/32", "1/8", "1/4", "3/8", "1/2", "5/8", "3/4", "7/8", "1/1",
];

#[derive(Clone, Copy)]
pub(in crate::devices_editor) enum Quantity {
    Linear(f64, f64, &'static str, usize),
    Log(f64, f64, &'static str, usize),
    Square(f64, &'static str),
    FilterHold,
    FilterSmooth,
    AboveRatio,
    BelowRatio,
    SignedHz,
    Division,
}

impl Quantity {
    pub(in crate::devices_editor) fn effect(kind: i32, index: usize, rate: f64) -> Option<Self> {
        use Quantity::*;
        Some(match (kind, index) {
            (7, 0) => Log(30., 18000., "Hz", 0),
            (7, 1 | 4 | 9 | 12..=14) => Linear(0., 100., "%", 0),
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
            (10, 33) => Log(5., 800., "ms", 1),
            (10, 34) => Linear(0., 6., "st", 1),
            (12, 0) => Linear(1., 24., "bit", 1),
            (12, 1) => Log(500., rate * 0.48, "Hz", 0),
            (12, 6) => Log(200., 20_000., "Hz", 0),
            (12, 9) | (18, 3) => Linear(-12., 12., "dB", 1),
            (12, 10) => Linear(-12., 24., "dB", 1),
            (17, 0) => Linear(0., 30., "dB", 1),
            (18, 0) => Linear(-36., 0., "LUFS", 1),
            (18, 5) => Log(0.4, 10., "s", 1),
            (18, 6) => Linear(0., 24., "dB", 1),
            (18, 8) => Linear(-6., 0., "dBTP", 1),
            (18, 9) => Linear(-24., 24., "dB", 1),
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
            (30, 10 | 16) => Division,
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
        let raw = raw.clamp(0., 1.);
        let (value, unit, places) = match self {
            Self::Linear(lo, hi, u, p) => (lo + raw * (hi - lo), u, p),
            Self::Log(lo, hi, u, p) => (lo * (hi / lo).powf(raw), u, p),
            Self::Square(max, u) => (max * raw * raw, u, 2),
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
            Self::Division => return BEATS[(12. * raw).round() as usize].to_owned(),
        };
        let space = if matches!(unit, "%" | "°") { "" } else { " " };
        let places = if matches!(unit, "st" | "Hz") && value.fract().abs() < 1e-5 {
            0
        } else {
            places
        };
        format!("{value:.places$}{space}{unit}")
    }

    pub(in crate::devices_editor) fn parse(self, text: &str) -> Option<f64> {
        let unit = match self {
            Self::Linear(_, _, u, _) | Self::Log(_, _, u, _) | Self::Square(_, u) => u,
            Self::FilterHold if matches!(text.trim(), "∞" | "inf") => return Some(1.),
            Self::FilterSmooth if text.trim().eq_ignore_ascii_case("off") => return Some(0.),
            Self::FilterHold | Self::FilterSmooth => "ms",
            Self::AboveRatio | Self::BelowRatio => return self.parse_ratio(text),
            Self::SignedHz => "Hz",
            Self::Division => {
                return BEATS
                    .iter()
                    .position(|b| b.eq_ignore_ascii_case(text.trim()))
                    .map(|i| i as f64 / 12.0);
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
            Self::Linear(lo, hi, "st", 0) => (value.round() - lo) / (hi - lo),
            Self::Linear(lo, hi, _, _) => (value - lo) / (hi - lo),
            Self::Log(lo, hi, _, _) => (value.max(lo) / lo).ln() / (hi / lo).ln(),
            Self::Square(max, _) => (value.max(0.) / max).sqrt(),
            Self::FilterHold => (value.max(0.) / 400.).sqrt(),
            Self::FilterSmooth => (value.max(0.) / 120.).sqrt(),
            Self::SignedHz => 0.5 + 0.5 * value.signum() * (value.abs() / 10_000.).sqrt(),
            Self::Division | Self::AboveRatio | Self::BelowRatio => unreachable!(),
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
            Self::Division => (value * 12.).round() / 12.,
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
}
