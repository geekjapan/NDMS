// SPDX-License-Identifier: AGPL-3.0-only
// Horizontal peak meters follow Nota MeterBar at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::theme::{DANGER, GREEN, WARNING, WELL, role_color};
use eframe::egui::{self, Rect, Sense, Ui};

pub(super) fn meter(ui: &mut Ui, label: &str, levels: Option<[f32; 2]>) {
    let levels = levels.filter(|pair| pair.iter().all(|p| p.is_finite() && *p >= 0.));
    let db = levels.unwrap_or_default().map(|peak| 20. * peak.log10());
    let reading = match levels {
        None => "—".to_string(),
        Some(_) if db[0].max(db[1]) < -60. => "−∞ dB".to_string(),
        Some(_) => format!("{:.1} dB", db[0].max(db[1])),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        let width = (ui.available_width() - 70.).max(20.);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 8.), Sense::click());
        let id = ui.id().with(("peak-hold", label));
        let mut hold = ui.data(|data| data.get_temp::<[f32; 2]>(id)).unwrap_or(db);
        if response.clicked() || levels.is_none() {
            hold = db;
        }
        response.on_hover_text("Click to clear peak hold");
        let zones = [
            (-60., -6., role_color("MeterSafe", GREEN)),
            (-6., 0., role_color("MeterHot", WARNING)),
            (0., 6., role_color("MeterOver", DANGER)),
        ];
        let x = |level: f32| egui::remap_clamp(level, -60.0..=6.0, rect.x_range());
        for (channel, level) in db.into_iter().enumerate() {
            let top = rect.top() + 5. * channel as f32;
            let span = top..=top + 3.;
            let held = hold[channel].max(level);
            hold[channel] = held;
            ui.painter()
                .rect_filled(Rect::from_x_y_ranges(rect.x_range(), span.clone()), 1, WELL);
            for (from, to, color) in zones {
                if level > from {
                    ui.painter().rect_filled(
                        Rect::from_x_y_ranges(x(from)..=x(level.min(to)), span.clone()),
                        0,
                        color,
                    );
                }
                if held >= from && (held < to || to == 6.) {
                    ui.painter().vline(x(held), span.clone(), (1., color));
                }
            }
        }
        ui.data_mut(|data| data.insert_temp(id, hold));
        ui.small(reading);
    });
}
