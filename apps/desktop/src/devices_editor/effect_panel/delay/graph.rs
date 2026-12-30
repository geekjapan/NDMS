// SPDX-License-Identifier: AGPL-3.0-only
// Shared time-effect plots follow Nota's SpaceGraphs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Align2, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, Ui};

use super::super::{Panel, Plot, fraction, frequency};
use crate::devices_editor::filter_graph::{SPECTRUM_SAMPLES, spectrum_bands};
use crate::theme::role;
use ndms_effects::EffectObserver;

const HEADER: usize = 11;
pub(in super::super) const LEVEL_POINTS: usize = 1536;
const WET: usize = HEADER + LEVEL_POINTS;
const SPECTRUM: usize = WET + LEVEL_POINTS;
pub(in super::super) const POINT_SECONDS: f64 = 0.004;

pub(in super::super) struct History<'a> {
    pub input: &'a [f32],
    pub wet: &'a [f32],
}

impl<'a> History<'a> {
    pub fn read(scope: &'a [f32]) -> Option<Self> {
        let input = scope.get(HEADER..WET)?;
        let wet = scope.get(WET..SPECTRUM)?;
        Some(Self { input, wet })
    }

    pub fn hit(&self) -> Option<usize> {
        let mut k = (3..self.input.len()).rev().find(|&k| {
            let level = self.input[k];
            level > -50.0 && level - self.input[k - 3] > 9.0 && level >= self.input[k - 1]
        })?;
        while k > 3 && self.input[k - 1] - self.input[k - 4] > 9.0 {
            k -= 1;
        }
        Some(k)
    }
}

/// Nota keeps one device, and its scrolling rings, across edits and bypass. Here every rebuilt
/// graph starts a new ring and a bypassed insert has none, so lay the earlier rings of this
/// device under the current one while they still hold a level. They scroll on the wall clock
/// and keep neither the processor nor its audio alive.
pub(in super::super) fn retain_history(
    ui: &Ui,
    card: super::super::Card<'_>,
    generation: u64,
    live: Option<&EffectObserver>,
    samples: &mut [f32],
    count: usize,
) -> usize {
    let key = ui.id().with((
        "level-history",
        generation,
        card.id,
        card.value["builtinKind"].as_u64(),
    ));
    let mut rings = ui
        .data_mut(|data| std::mem::take(data.get_temp_mut_or_default::<Vec<EffectObserver>>(key)));
    if let Some(live) = live
        && !rings.last().is_some_and(|ring| ring.same_source(live))
    {
        rings.push(live.clone());
    }
    let Some(newest) = rings.pop() else {
        return count;
    };
    let mut total = count;
    let mut old = [0.0; SPECTRUM + SPECTRUM_SAMPLES];
    // A ring has nothing to add where a newer graph already measured.
    let mut end = first_level(&samples[..count]);
    let mut lay_under = |ring: &EffectObserver| {
        let len = ring.read_desktop_scope(&mut old);
        if len < SPECTRUM {
            return false;
        }
        if total < SPECTRUM {
            if total == 0 {
                samples[4..HEADER].copy_from_slice(&old[4..HEADER]);
            }
            samples[HEADER..SPECTRUM].fill(-120.0);
            total = SPECTRUM;
        }
        for layer in [HEADER, WET] {
            samples[layer..layer + end].copy_from_slice(&old[layer..layer + end]);
        }
        let first = first_level(&old[..len]);
        end = end.min(first);
        first < LEVEL_POINTS
    };
    // The newest graph may still be running while its replacement is prepared.
    let scrolling = live.is_none() && lay_under(&newest);
    rings.reverse();
    rings.retain(lay_under);
    rings.reverse();
    if scrolling || !rings.is_empty() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    rings.push(newest);
    ui.data_mut(|data| data.insert_temp(key, rings));
    total
}

/// The index of the oldest measured level, or `LEVEL_POINTS` in a silent or missing history.
fn first_level(scope: &[f32]) -> usize {
    History::read(scope)
        .and_then(|h| {
            let mut levels = h.input.iter().zip(h.wet);
            levels.position(|(input, wet)| input.max(*wet) > -120.0)
        })
        .unwrap_or(LEVEL_POINTS)
}

pub(in super::super) fn levels(
    samples: &[f32],
    start: f64,
    peak: f32,
) -> impl Iterator<Item = (f64, f32)> + '_ {
    samples.chunks(2).enumerate().map(move |(i, bucket)| {
        (
            start + i as f64 * POINT_SECONDS * 2.0,
            bucket.iter().copied().fold(-120.0, f32::max) - peak,
        )
    })
}

pub(in super::super) fn wash(p: &Painter, points: &[Pos2], base: f32) {
    let mut mesh = Mesh::default();
    // ReverbViews.cs:239, DelayViews.cs:53
    let tint = role("TextTertiary").gamma_multiply_u8(0x40);
    for (i, at) in points.iter().enumerate() {
        mesh.colored_vertex(*at, tint);
        mesh.colored_vertex(egui::pos2(at.x, base), tint);
        if i > 0 {
            let n = 2 * i as u32;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n, n - 1, n + 1);
        }
    }
    if points.len() > 1 {
        p.add(Shape::mesh(mesh));
    }
}

pub(in super::super) fn duration(seconds: f64) -> String {
    if seconds < 1.0 {
        format!("{:.0} ms", seconds * 1000.0)
    } else {
        format!("{seconds:.2} s")
    }
}

pub(in super::super) fn hz_label(hz: f64) -> String {
    if hz < 1_000.0 {
        format!("{hz:.0} Hz")
    } else {
        format!("{:.2} kHz", hz / 1_000.0)
    }
}

pub(in super::super) fn axis(p: &Painter, at: Pos2, align: Align2, text: impl ToString) {
    p.text(at, align, text, FontId::monospace(9.0), role("TextAxis"));
}

pub(in super::super) struct Cut {
    pub param: usize,
    pub min: f64,
    pub max: f64,
}

impl Cut {
    fn hz(&self, value: f64) -> f64 {
        self.min * (self.max / self.min).powf(value)
    }

    fn value(&self, hz: f64) -> f64 {
        (hz / self.min).ln() / (self.max / self.min).ln()
    }
}

pub(in super::super) fn edit_cuts(
    ui: &Ui,
    panel: &mut Panel<'_>,
    plot: &Plot,
    rect: Rect,
    cuts: [Cut; 2],
) -> ([(f64, f64); 2], Option<usize>) {
    let mut values = cuts.each_ref().map(|cut| panel.value(cut.param));
    let mut held = None;
    if let Some(g) = plot.drag(ui) {
        let start = f64::from((g.start.x - rect.left()) / rect.width());
        let [low, high] = std::array::from_fn(|i| (start - fraction(cuts[i].hz(values[i]))).abs());
        let selected = usize::from(high < low);
        held = Some(selected);
        let cut = &cuts[selected];
        let hz = frequency(f64::from((g.at.x - rect.left()) / rect.width()));
        values[selected] = panel.edit(g, cut.param, cut.value(hz));
    }
    let cuts = std::array::from_fn(|i| (values[i], cuts[i].hz(values[i])));
    (cuts, held)
}

pub(in super::super) fn x_at(rect: Rect, hz: f64) -> f32 {
    egui::lerp(rect.x_range(), fraction(hz) as f32)
}

pub(in super::super) fn frequency_grid(p: &Painter, rect: Rect) {
    let grid = role("VizGrid");
    for (hz, label) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
        let x = x_at(rect, hz);
        p.vline(x, rect.y_range(), Stroke::new(1.0, grid));
        if rect.width() >= 105.0 {
            axis(
                p,
                egui::pos2(x, rect.bottom() + 2.0),
                Align2::CENTER_TOP,
                label,
            );
        }
    }
}

pub(in super::super) fn wet_level(ui: &mut Ui, scope: &[f32]) {
    if let Some(&peak) = scope.first().filter(|p| p.is_finite() && **p >= 0.0) {
        if peak > 1e-5 {
            ui.label(format!("Wet {:.1} dB", 20.0 * peak.log10()));
        } else {
            ui.label(loc("Wet −∞ dB"));
        }
    }
}

#[derive(Clone, Copy)]
pub(in super::super) enum Spectrum {
    Echoes,
    Tail,
}

impl Spectrum {
    fn follow(self, shown: f32, measured: f32, frames: f32, sounding: bool) -> f32 {
        match self {
            Self::Echoes => {
                let hold: f32 = if measured > shown { 0.4 } else { 0.85 };
                measured + (shown - measured) * hold.powf(frames)
            }
            Self::Tail => {
                let fall = if sounding { 1.2 } else { 6.0 };
                measured.max(shown - fall * frames)
            }
        }
    }
}

pub(in super::super) fn spectrum(
    ui: &Ui,
    p: &Painter,
    rect: Rect,
    panel: &Panel<'_>,
    style: Spectrum,
) -> bool {
    type Readback = (f64, [f32; 128]);
    let id = ui
        .id()
        .with(("wet-spectrum", panel.card.id, panel.stamp.generation));
    let Some(samples) = panel.scope.get(SPECTRUM..SPECTRUM + SPECTRUM_SAMPLES) else {
        ui.data_mut(|data| data.remove::<Readback>(id));
        return false;
    };
    let bands = spectrum_bands(panel.rate, samples, frequency);
    let now = ui.input(|input| input.time);
    let shown = ui.data_mut(|data| {
        let initial = now - 1.0 / 30.0;
        let (last, shown) = data.get_temp_mut_or_insert_with(id, || (initial, [-120.0; 128]));
        let frames = ((now - *last).max(0.0) * 30.0) as f32;
        *last = now;
        for (shown, measured) in shown.iter_mut().zip(bands.unwrap_or([-120.0; 128])) {
            *shown = style.follow(*shown, measured, frames, bands.is_some());
        }
        *shown
    });
    if !shown.iter().any(|&db| db > -96.0) {
        return false;
    }
    let points = shown
        .iter()
        .enumerate()
        .map(|(i, &db)| {
            egui::pos2(
                egui::lerp(rect.x_range(), (i as f32 + 0.5) / shown.len() as f32),
                egui::lerp(rect.y_range(), (-db / 96.0).clamp(0.0, 1.0)),
            )
        })
        .collect();
    // FilterGraphBase.cs:30, SpaceGraphs.cs:319
    let ink = match style {
        Spectrum::Echoes => role("TextAxis").gamma_multiply_u8(0x8C),
        Spectrum::Tail => role("TextTertiary"),
    };
    p.add(Shape::line(points, Stroke::new(1.0, ink)));
    true
}

#[cfg(test)]
#[test]
fn analyser_decay_preserves_the_previous_echo_between_hits() {
    let drawn = Spectrum::Echoes.follow(-120.0, -20.0, 1.0, true);
    assert!((drawn + 60.0).abs() < 1e-5);
    assert!((Spectrum::Echoes.follow(drawn, -120.0, 1.0, false) + 69.0).abs() < 1e-5);
    assert_eq!(Spectrum::Tail.follow(-60.0, -20.0, 1.0, true), -20.0);
    assert_eq!(Spectrum::Tail.follow(-20.0, -120.0, 2.0, false), -32.0);
}

pub(in super::super) fn handle(p: &Painter, at: Pos2, lit: bool) {
    // DelayViews.cs:260, FilterGraphBase.cs:136, ReverbViews.cs:289
    let fill = role(if lit { "AccentBright" } else { "BgSunken" });
    p.circle(at, 3.5, fill, Stroke::new(1.5, role("AccentBright")));
}
