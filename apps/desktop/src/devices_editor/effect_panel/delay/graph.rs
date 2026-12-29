// SPDX-License-Identifier: AGPL-3.0-only
// Shared time-effect plots follow Nota's SpaceGraphs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align2, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, Ui};

use super::super::{Panel, Plot, fraction, frequency};
use crate::devices_editor::filter_graph::{SPECTRUM_SAMPLES, spectrum_bands};
use crate::theme::{AMBER, GRID, MUTED, WELL};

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

// Bypass detaches the insert. Keep reading its scrolling levels while the card
// is on screen, without keeping the processor or its audio alive.
pub(in super::super) fn retain_history(
    ui: &Ui,
    card: super::super::Card<'_>,
    generation: u64,
    live: Option<&ndms_effects::EffectObserver>,
    samples: &mut [f32],
    count: usize,
) -> usize {
    type Readers = egui::cache::FramePublisher<egui::Id, (ndms_effects::EffectObserver, bool)>;
    let key = ui.id().with((
        "echo-history",
        generation,
        card.id,
        card.value["builtinKind"].as_u64(),
    ));
    let bypass = card.value["bypassed"] == true;
    let last = ui.memory_mut(|mem| mem.caches.cache::<Readers>().get(&key).cloned());
    if let Some((previous, was_bypassed)) = last
        && (bypass || was_bypassed)
        && History::read(&samples[..count])
            .and_then(|h| h.hit())
            .is_none()
    {
        let mut old = [0.0; SPECTRUM + SPECTRUM_SAMPLES];
        let len = previous.read_desktop_scope(&mut old);
        if History::read(&old[..len]).and_then(|h| h.hit()).is_some() {
            samples[HEADER..SPECTRUM].copy_from_slice(&old[HEADER..SPECTRUM]);
            if count == 0 {
                samples[4..HEADER].copy_from_slice(&old[4..HEADER]);
            }
            ui.memory_mut(|mem| mem.caches.cache::<Readers>().set(key, (previous, true)));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
            return count.max(SPECTRUM);
        }
    }
    if let Some(observer) = live {
        ui.memory_mut(|mem| {
            mem.caches
                .cache::<Readers>()
                .set(key, (observer.clone(), false))
        });
    }
    count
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
    let tint = MUTED.gamma_multiply(0.22);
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
    p.text(at, align, text, FontId::monospace(9.0), MUTED);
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
) -> [(f64, f64); 2] {
    let mut values = cuts.each_ref().map(|cut| panel.value(cut.param));
    if let Some(g) = plot.drag(ui) {
        let start = f64::from((g.start.x - rect.left()) / rect.width());
        let [low, high] = std::array::from_fn(|i| (start - fraction(cuts[i].hz(values[i]))).abs());
        let selected = usize::from(high < low);
        let cut = &cuts[selected];
        let hz = frequency(f64::from((g.at.x - rect.left()) / rect.width()));
        values[selected] = panel.edit(g, cut.param, cut.value(hz));
    }
    std::array::from_fn(|i| (values[i], cuts[i].hz(values[i])))
}

pub(in super::super) fn x_at(rect: Rect, hz: f64) -> f32 {
    egui::lerp(rect.x_range(), fraction(hz) as f32)
}

pub(in super::super) fn frequency_grid(p: &Painter, rect: Rect) {
    for (hz, label) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
        let x = x_at(rect, hz);
        p.vline(x, rect.y_range(), Stroke::new(1.0, GRID));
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
            ui.label("Wet −∞ dB");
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
    p.add(Shape::line(
        points,
        Stroke::new(1.0, MUTED.gamma_multiply(0.7)),
    ));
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

pub(in super::super) fn handle(p: &Painter, at: Pos2, active: bool) {
    let ink = if active { AMBER } else { MUTED };
    p.circle(at, 3.5, WELL, Stroke::new(1.5, ink));
}
