// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PrismGrMeter at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align2, Rect, Sense, Stroke, StrokeKind, Ui};

use super::{Bands, Controls, NAMES, Panel, colors};
use crate::theme::{AMBER, INK, color as themed, numeric, role};

pub(super) fn show(ui: &mut Ui, panel: &mut Panel<'_>, controls: &Controls, bands: &mut Bands) {
    let active = bands.active();
    let solo = (panel.value(10) as f32 * 3.).round() as usize;
    let hold = panel.value(11) >= 0.5;
    let now = ui.input(|input| input.time);
    let id = ui.id().with("prism-peaks");
    let mut peaks = ui
        .data(|d| d.get_temp::<[(f32, f64); 3]>(id))
        .unwrap_or_default();
    ui.label(crate::settings::loc("Gain reduction · dB"));
    let width = ui.available_width().min(240.);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 94.), Sense::hover());
    let p = ui.painter_at(rect);
    let step = (rect.width() - 20.).max(0.) / 3.;
    let y = |db: f32| rect.top() + 60. * (db / 12.).clamp(0., 1.);
    for (db, label) in [(0., "0"), (6., "−6"), (12., "−12")] {
        p.text(
            egui::pos2(rect.right(), y(db).clamp(rect.top() + 5., rect.top() + 55.)),
            Align2::RIGHT_CENTER,
            label,
            numeric(9.),
            role("TextDisabled"), // PrismDeviceBody.cs:453
        );
    }
    for (i, peak) in peaks.iter_mut().enumerate() {
        let on = active.contains(&i);
        let col = Rect::from_min_size(
            rect.min + egui::vec2(step * i as f32, 0.),
            egui::vec2(step, rect.height()),
        );
        let response = ui.interact(col, id.with(i), Sense::click());
        if on
            && response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        {
            bands.selected = i;
        }
        let color = colors()[i];
        // PrismDeviceBody.cs:443
        let value = if bands.selected == i {
            role("TextPrimary")
        } else {
            color
        };
        let x = col.center().x;
        let bar = Rect::from_center_size(egui::pos2(x, y(6.)), egui::vec2(14., 60.));
        p.rect_filled(bar, 2, role("Groove")); // PrismViews.cs:487
        if on && solo == i + 1 {
            p.rect_stroke(
                bar.expand(1.),
                2,
                Stroke::new(1., themed(AMBER)),
                StrokeKind::Outside,
            );
        }
        let Some(scope) = panel.scope.get(..6).filter(|_| on) else {
            *peak = (0., now);
            p.text(
                egui::pos2(x, y(12.) + 9.),
                Align2::CENTER_CENTER,
                "—",
                numeric(10.),
                value,
            );
            continue;
        };
        let gr = scope[i].max(0.);
        let boost = scope[i + 3].max(0.);
        if gr >= peak.0 {
            *peak = (gr, now);
        } else if now - peak.1 > 1.5 {
            peak.0 = (peak.0 - 0.2).max(gr);
        }
        if gr > 0.01 {
            p.rect_filled(
                Rect::from_x_y_ranges(bar.x_range(), y(0.)..=y(gr)),
                1,
                color,
            );
        }
        if boost > 0.01 {
            p.rect_filled(
                Rect::from_x_y_ranges(bar.x_range(), y(12. - boost)..=y(12.)),
                1,
                color.gamma_multiply_u8(0x70), // PrismViews.cs:491
            );
        }
        if hold && peak.0 > 0.05 {
            p.hline(bar.x_range(), y(peak.0), Stroke::new(1., themed(INK)));
        }
        let label = if boost > gr + 0.05 {
            format!("+{boost:.1}")
        } else if gr > 0.05 {
            format!("−{gr:.1}")
        } else {
            "0.0".into()
        };
        if step >= 33. {
            p.text(
                egui::pos2(x, y(12.) + 9.),
                Align2::CENTER_CENTER,
                label,
                numeric(10.),
                value,
            );
        }
    }
    for i in active.clone() {
        let x = rect.left() + step * (i as f32 + 0.5);
        let label = if step >= 30. {
            NAMES[i]
        } else {
            &NAMES[i][..1]
        };
        p.text(
            egui::pos2(x, rect.bottom()),
            Align2::CENTER_BOTTOM,
            label,
            numeric(10.),
            // PrismDeviceBody.cs:444
            if i == bands.selected {
                role("TextPrimary")
            } else {
                role("TextTertiary")
            },
        );
    }
    ui.data_mut(|d| d.insert_temp(id, peaks));
    ui.horizontal_wrapped(|ui| {
        for (i, name) in ["Solo L", "Solo M", "Solo H"].into_iter().enumerate() {
            let lit = solo == i + 1;
            let response = ui.add_enabled(active.contains(&i), egui::Button::selectable(lit, name));
            controls.automation(ui, panel, 10, &response, None);
            if response.clicked() {
                panel.set(10, if lit { 0. } else { (i + 1) as f64 / 3. });
            }
        }
        controls.toggle(ui, panel, 11, "Peak hold");
    });
}
