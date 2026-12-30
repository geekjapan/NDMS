// SPDX-License-Identifier: AGPL-3.0-only
// PentadViews.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::theme;
use eframe::egui::{self, Rect, Sense, Stroke, StrokeKind, Ui};

pub(super) fn voices(ui: &mut Ui, scope: &[f32], polyphony: f64) {
    let configured = [5, 10, 16][(polyphony * 2.).round() as usize];
    let Some(&[poly, active, ..]) = scope.get(..8) else {
        ui.label(theme::secondary(format!("{configured} voices")));
        return;
    };
    if !matches!(poly, 5. | 10. | 16.) || !active.is_finite() {
        return;
    }
    ui.label(format!("{active:.0}/{poly:.0} voices"));
    let Some(levels) = scope.get(8..24) else {
        return;
    };
    let count = poly as usize;
    let gap = 3.;
    let size = ((ui.available_width() + gap) / poly - gap).clamp(2., 15.);
    let (row, _) =
        ui.allocate_exact_size(egui::vec2((size + gap) * poly - gap, size), Sense::hover());
    for (i, level) in levels[..count].iter().copied().enumerate() {
        let left = row.min + egui::vec2((size + gap) * i as f32, 0.);
        let cell = Rect::from_min_size(left, egui::Vec2::splat(size));
        let lit = level > 0.0005;
        // PentadViews.cs:141-153
        let color = if lit {
            theme::role("Accent")
        } else {
            theme::role("BorderDefault")
        };
        let fill = if lit {
            color.gamma_multiply((34. + level.clamp(0., 1.) * 64.) / 255.)
        } else {
            theme::role("BgSunken")
        };
        ui.painter()
            .rect(cell, 2., fill, Stroke::new(1., color), StrokeKind::Inside);
        if size >= 12. {
            ui.painter().text(
                cell.center(),
                egui::Align2::CENTER_CENTER,
                i + 1,
                egui::FontId::proportional(9.),
                if lit {
                    theme::role("AccentBright")
                } else {
                    theme::role("TextDisabled")
                },
            );
        }
    }
}

pub(super) fn sum(ui: &mut Ui, scope: &[f32]) {
    let Some(&peak) = scope.get(4).filter(|v| v.is_finite()) else {
        return;
    };
    let db = 20. * (peak.max(0.) * 0.6).log10();
    if peak > 1e-4 {
        ui.label(format!("Sum {db:.1} dB"));
    } else {
        ui.label("Sum −∞ dB");
    }
    let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 5.), Sense::hover());
    // MeterBar.cs:86,134-136
    ui.painter().rect_filled(bar, 2., theme::role("Well"));
    let x = |d: f32| bar.left() + bar.width() * (d + 48.) / 51.;
    for (low, high, color) in [
        (-48., -6., theme::role("MeterSafe")),
        (-6., 0., theme::role("MeterHot")),
        (0., 3., theme::role("MeterOver")),
    ] {
        if db > low {
            ui.painter().rect_filled(
                Rect::from_x_y_ranges(x(low)..=x(db.min(high)), bar.y_range()),
                0.,
                color,
            );
        }
    }
}
