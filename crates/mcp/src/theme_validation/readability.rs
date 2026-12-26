// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW ThemeFile.Readability at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use super::Warning;

const SURFACES: [&str; 5] = [
    "BgApp",
    "Panel",
    "SurfaceRaised",
    "SurfaceHover",
    "BgSunken",
];
const STATES: [&str; 4] = ["Accent", "Mute", "Solo", "Record"];
const TRACKS: [&str; 9] = [
    "Track1", "Track2", "Track3", "Track4", "Track5", "Track6", "Track7", "Track8", "Track9",
];

enum Metric {
    Contrast,
    ReadableInk,
    Distance,
}

struct Pairing {
    id: &'static str,
    first: &'static str,
    second: Option<&'static str>,
    minimum: f64,
    metric: Metric,
}

pub(super) fn warnings(colors: &BTreeMap<String, u32>) -> Vec<Warning> {
    let mut checks = Vec::new();
    let mut contrast = |id, first, second, minimum| {
        checks.push(Pairing {
            id,
            first,
            second: Some(second),
            minimum,
            metric: Metric::Contrast,
        })
    };
    for name in ["TextPrimary", "TextSecondary", "TextMuted"] {
        for surface in SURFACES {
            contrast("T3.1", name, surface, 4.5);
        }
    }
    for surface in SURFACES {
        contrast("T3.2", "TextTertiary", surface, 3.0);
    }
    for name in ["TextFaint", "TextDisabled", "TextAxis"] {
        for surface in SURFACES {
            contrast("T3.3", name, surface, 2.5);
        }
    }
    for surface in ["BgApp", "Panel", "BgSunken"] {
        contrast("T3.4", "AccentBright", surface, 2.3);
    }
    for fill in STATES {
        checks.push(ink("T3.5", fill, 4.5));
    }
    for (first, second) in [("RecordInk", "Record"), ("SuccessInk", "Success")] {
        checks.push(Pairing {
            id: "T3.9",
            first,
            second: Some(second),
            minimum: 4.5,
            metric: Metric::Contrast,
        });
    }
    for fill in TRACKS.into_iter().chain(["ReturnA", "ReturnB"]) {
        checks.push(ink("T3.6", fill, 3.0));
    }
    for (names, id, minimum) in [
        (TRACKS.as_slice(), "T3.7", 12.),
        (STATES.as_slice(), "T3.8", 15.),
    ] {
        for (index, &first) in names.iter().enumerate() {
            for &second in &names[index + 1..] {
                checks.push(Pairing {
                    id,
                    first,
                    second: Some(second),
                    minimum,
                    metric: Metric::Distance,
                });
            }
        }
    }
    checks
        .iter()
        .filter_map(|check| check.warning(colors))
        .collect()
}

fn ink(id: &'static str, first: &'static str, minimum: f64) -> Pairing {
    Pairing {
        id,
        first,
        second: None,
        minimum,
        metric: Metric::ReadableInk,
    }
}

impl Pairing {
    fn warning(&self, colors: &BTreeMap<String, u32>) -> Option<Warning> {
        let &a = colors.get(self.first)?;
        let b = self.second.map(|second| colors[second]);
        let (measured, description) = match self.metric {
            Metric::Contrast => (
                contrast(a, b?),
                format!("{} on {}", self.first, self.second?),
            ),
            Metric::ReadableInk => (
                contrast(a, 0xFF17181A).max(contrast(a, 0xFFFFFFFF)),
                format!("text on {}", self.first),
            ),
            Metric::Distance => (
                distance(a, b?),
                format!("{} vs {}", self.first, self.second?),
            ),
        };
        if measured >= self.minimum - 1e-9 {
            return None;
        }
        let value_2dp = (100. * measured).round_ties_even() / 100.;
        let message = match self.metric {
            Metric::Distance => format!(
                "{description}: colour distance {}, needs {} (hard to tell apart)",
                (10. * measured).round_ties_even() / 10.,
                self.minimum
            ),
            _ => format!(
                "{description}: contrast {value_2dp}, needs {}",
                self.minimum
            ),
        };
        Some(Warning {
            kind: "readability",
            pairing: Some(self.id),
            tokens: std::iter::once(self.first)
                .chain(self.second)
                .map(str::to_owned)
                .collect(),
            measured: value_2dp,
            minimum: self.minimum,
            message,
        })
    }
}

fn rgb(color: u32, threshold: f64) -> [f64; 3] {
    [16, 8, 0].map(|shift| {
        let value = f64::from((color >> shift) & 0xFF) / 255.;
        if value <= threshold {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn contrast(a: u32, b: u32) -> f64 {
    let luminance = |color| {
        let [r, g, b] = rgb(color, 0.03928);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn distance(a: u32, b: u32) -> f64 {
    let lab = |color| {
        let [r, g, b] = rgb(color, 0.04045);
        let [x, y, z] = [
            (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047,
            0.2126 * r + 0.7152 * g + 0.0722 * b,
            (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883,
        ]
        .map(|value| {
            if value > 0.008856 {
                value.cbrt()
            } else {
                7.787 * value + 16. / 116.
            }
        });
        [116. * y - 16., 500. * (x - y), 200. * (y - z)]
    };
    let [l1, a1, b1] = lab(a);
    let [l2, a2, b2] = lab(b);
    ((l1 - l2).powi(2) + (a1 - a2).powi(2) + (b1 - b2).powi(2)).sqrt()
}
