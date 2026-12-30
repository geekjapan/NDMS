// SPDX-License-Identifier: AGPL-3.0-only
// Spectrum capture and fit follow Nota's Eq8MatchHelper at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::settings::loc;

const POINTS: usize = 256;
const CENTERS: [f64; 8] = [
    45.0, 110.0, 260.0, 620.0, 1_500.0, 3_600.0, 8_200.0, 14_000.0,
];
type Spectrum = [f32; POINTS];

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureKind {
    Source,
    Reference,
}

#[derive(Clone)]
struct Capture {
    stamp: Stamp,
    kind: CaptureKind,
    start: f64,
    next: f64,
    frames: usize,
    average_power: [f64; POINTS],
}

impl Capture {
    fn new(stamp: Stamp, kind: CaptureKind, now: f64) -> Self {
        Self {
            stamp,
            kind,
            start: now,
            next: now,
            frames: 0,
            average_power: [0.0; POINTS],
        }
    }

    fn add(&mut self, now: f64, input: Option<&Spectrum>) -> Option<Spectrum> {
        if now < self.next {
            return None;
        }
        self.next = now + 0.045;
        let input = input.filter(|s| s.iter().any(|&db| db > -130.0))?;
        self.frames += 1;
        let weight = 1.0 / self.frames as f64;
        for (mean, &db) in self.average_power.iter_mut().zip(input) {
            let power = 10.0_f64.powf(f64::from(db.clamp(-140.0, 12.0)) / 10.0);
            *mean += (power - *mean) * weight;
        }
        Some(
            self.average_power
                .map(|p| (10.0 * p.max(1e-14).log10()) as f32),
        )
    }
}

#[derive(Clone, Default)]
struct State {
    source: Option<Spectrum>,
    capture: Option<Capture>,
}

#[derive(Clone)]
struct Shared {
    reference: Option<(Spectrum, &'static str)>,
    amount: f64,
    adaptive: bool,
    preview: bool,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            reference: None,
            amount: 0.75,
            adaptive: false,
            preview: true,
        }
    }
}

fn shared_id(generation: u64) -> egui::Id {
    egui::Id::new(("eq-match-reference", generation))
}

pub(super) fn reference(ui: &Ui, generation: u64) -> Option<Spectrum> {
    let shared = ui.data(|d| d.get_temp::<Shared>(shared_id(generation)))?;
    shared.preview.then_some(shared.reference?.0)
}

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>, view: usize) {
    let id = ui.id().with("eq-match");
    let shared_id = shared_id(panel.stamp.generation);
    let mut shared = ui
        .data(|d| d.get_temp::<Shared>(shared_id))
        .unwrap_or_default();
    let mut state = ui.data(|d| d.get_temp::<State>(id)).unwrap_or_default();
    let pre = graph::spectrum(panel.scope, EQ, 0);
    let key = graph::spectrum(panel.scope, EQ, 3);
    let live_pre = pre.filter(|_| panel.value(EQ.analyzer[5]) < 0.5);
    let now = ui.input(|input| input.time);

    if let Some(capture) = &mut state.capture {
        if now >= capture.start + 2.0 || capture.stamp != panel.stamp || live_pre.is_none() {
            state.capture = None;
        } else {
            if let Some(result) = capture.add(now, live_pre) {
                match capture.kind {
                    CaptureKind::Source => state.source = Some(result),
                    CaptureKind::Reference => {
                        shared.reference = Some((result, "Captured reference"))
                    }
                }
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(45));
        }
    }

    let mut content = |ui: &mut Ui| {
        let source = state.source.or(pre.copied());
        let from_ref = source.zip(shared.reference.as_ref().map(|r| r.0).or(key.copied()));
        let from_key = source.zip(key.copied());
        ui.push_id(panel.stamp.revision, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (kind, caption) in [
                    (CaptureKind::Source, "Capture source"),
                    (CaptureKind::Reference, "Capture reference"),
                ] {
                    let active = state.capture.as_ref().is_some_and(|c| c.kind == kind);
                    if ui
                        .add_enabled(
                            active || live_pre.is_some(),
                            egui::Button::new(if active { "Stop capture" } else { caption }),
                        )
                        .clicked()
                    {
                        state.capture = (!active).then(|| Capture::new(panel.stamp, kind, now));
                    }
                }
                if ui.button(loc("Pink target")).clicked() {
                    state.capture = None;
                    shared.reference = Some((pink(source.as_ref()), "Pink −4.5 dB/oct"));
                }
                if ui.button(loc("Reset match")).clicked() {
                    state = State::default();
                    shared = Shared::default();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut shared.adaptive, loc("Adaptive fit"));
                ui.checkbox(&mut shared.preview, loc("Reference preview"));
                ui.add(
                    egui::DragValue::new(&mut shared.amount)
                        .range(0.0..=2.0)
                        .speed(0.01)
                        .custom_formatter(|v, _| format!("Amount {:.0} %", v * 100.0))
                        .custom_parser(|text| {
                            text.trim()
                                .trim_end_matches('%')
                                .trim()
                                .parse::<f64>()
                                .ok()
                                .map(|v| v / 100.0)
                        }),
                );
            });
            ui.horizontal_wrapped(|ui| {
                for (caption, pair, sidechain) in [
                    ("Apply fit", from_ref, false),
                    ("Match sidechain", from_key, true),
                ] {
                    let fit = pair.and_then(|(source, target)| {
                        fit(&source, &target, shared.amount, shared.adaptive)
                    });
                    if ui
                        .add_enabled(fit.is_some(), egui::Button::new(caption))
                        .clicked()
                        && let Some(fit) = fit
                    {
                        apply(panel, &fit);
                        state.capture = None;
                        if sidechain && let Some(key) = key {
                            shared.reference = Some((*key, "Sidechain reference"));
                        }
                    }
                }
            });
        });
        let source = if state.source.is_some() {
            "Captured source"
        } else if pre.is_some() {
            "Live source"
        } else {
            "No source signal"
        };
        let target = shared.reference.as_ref().map_or(
            if key.is_some() {
                "Live sidechain"
            } else {
                "No reference"
            },
            |r| r.1,
        );
        ui.label(format!("{source} · {target}"));
    };
    if view == VIEW_XL {
        ui.label(loc("EQ Match"));
        content(ui);
    } else {
        ui.collapsing(loc("EQ Match"), content);
    }
    ui.data_mut(|d| {
        d.insert_temp(id, state);
        d.insert_temp(shared_id, shared);
    });
}

fn pink(source: Option<&Spectrum>) -> Spectrum {
    let (sum, count) = source
        .into_iter()
        .flat_map(|s| &s[POINTS / 3..(2 * POINTS) / 3])
        .filter(|&&db| db > -95.0)
        .fold((0.0, 0), |(sum, count), &db| {
            (sum + f64::from(db), count + 1)
        });
    let anchor = if count == 0 {
        -36.0
    } else {
        sum / f64::from(count)
    };
    std::array::from_fn(|i| {
        let hz = frequency(i as f64 / (POINTS - 1) as f64);
        (anchor - 4.5 * (hz / 1_000.0).log2()).clamp(-110.0, 6.0) as f32
    })
}

struct FitBand {
    shape: usize,
    hz: f64,
    gain: f64,
    q: f64,
}

fn fit(source: &Spectrum, target: &Spectrum, amount: f64, adaptive: bool) -> Option<[FitBand; 8]> {
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let mut delta = [None; POINTS];
    for (i, (&src, &dst)) in source.iter().zip(target).enumerate() {
        if src.is_finite() && dst.is_finite() && src > -95.0 && dst > -95.0 {
            delta[i] = Some(f64::from(dst) - f64::from(src));
        }
    }
    if delta.iter().all(Option::is_none) {
        return None;
    }
    let smooth: [f64; POINTS] =
        std::array::from_fn(|i| mean(&delta[i.saturating_sub(3)..=(i + 3).min(POINTS - 1)]));
    let cap = (18.0 * amount).clamp(12.0, 24.0);
    let index = |hz| (fraction(hz) * (POINTS - 1) as f64).round() as usize;
    Some(std::array::from_fn(|b| {
        let last = CENTERS.len() - 1;
        let center = CENTERS[b];
        let lo = if b == 0 {
            25.0
        } else {
            (CENTERS[b - 1] * center).sqrt()
        };
        let hi = if b == last {
            18_000.0
        } else {
            (center * CENTERS[b + 1]).sqrt()
        };
        let indices = index(lo)..=index(hi);
        let avg = mean(&delta[indices.clone()]);
        let shape = if b == 0 {
            1
        } else if b == last {
            4
        } else {
            2
        };
        let mut band = FitBand {
            shape,
            hz: center,
            gain: avg,
            q: if shape == 2 { 1.15 } else { 0.71 },
        };
        if adaptive
            && shape == 2
            && let Some(peak) = indices
                .filter(|&i| delta[i].is_some())
                .max_by(|&i, &j| smooth[i].abs().total_cmp(&smooth[j].abs()).then(j.cmp(&i)))
        {
            band.hz = frequency(peak as f64 / (POINTS - 1) as f64).clamp(lo * 1.05, hi * 0.95);
            band.gain = 0.65 * smooth[peak] + 0.35 * avg;
            band.q = (1.15 + (smooth[peak] - avg).abs() * 0.18).clamp(1.0, 2.8);
        }
        band.gain = (band.gain * amount).clamp(-cap, cap);
        band
    }))
}

fn mean(samples: &[Option<f64>]) -> f64 {
    let (sum, count) = samples
        .iter()
        .flatten()
        .fold((0.0, 0), |(sum, count), value| (sum + value, count + 1));
    sum / f64::from(count.max(1))
}

fn apply(panel: &mut Panel<'_>, bands: &[FitBand; 8]) {
    for (b, band) in bands.iter().enumerate() {
        let base = b * EQ.stride;
        panel.set(base, f64::from(band.gain.abs() > 0.25));
        panel.set(base + 1, band.shape as f64);
        panel.set(base + 2, band.hz);
        panel.set(base + 3, band.gain);
        panel.set(base + 4, band.q);
        panel.set(EQ.slope + b, 0.0);
        panel.set(EQ.channel + b, 0.0);
    }
}

#[test]
fn capture_averages_power_and_fit_tracks_reference_difference() {
    let stamp = Stamp {
        generation: 1,
        revision: 0,
    };
    let mut capture = Capture::new(stamp, CaptureKind::Source, 0.0);
    assert_eq!(
        capture.add(0.0, Some(&[-20.0; POINTS])),
        Some([-20.0; POINTS])
    );
    assert_eq!(capture.add(0.01, Some(&[-40.0; POINTS])), None);
    let averaged = capture.add(0.1, Some(&[-40.0; POINTS])).unwrap();
    assert!((averaged[128] + 22.9671).abs() < 0.0001);
    let source = [-50.0; POINTS];
    let target = [-42.0; POINTS];
    let bands = fit(&source, &target, 0.75, false).unwrap();
    assert!(bands.iter().all(|band| (band.gain - 6.0).abs() < 0.001));
    assert_eq!((bands[0].shape, bands[7].shape), (1, 4));
    assert!((bands[3].hz - 620.0).abs() < 0.01);
    assert!(fit(&[-100.0; POINTS], &target, 1.0, true).is_none());
    assert!(fit(&source, &target, 0.0, true).is_none());

    let pink = pink(Some(&source));
    assert!(pink[80] > pink[160]);
    let mut peak = source;
    peak[133..=139].fill(-33.0);
    let adaptive = fit(&source, &peak, 1.0, true).unwrap();
    assert!(adaptive[3].q > 1.2);
    assert_ne!(adaptive[3].hz, 620.0);
}
