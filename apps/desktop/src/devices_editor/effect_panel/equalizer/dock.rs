// SPDX-License-Identifier: AGPL-3.0-only
// Band selectors follow Nota EqBottomDock at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::{
    devices_editor::parameters::cv_control,
    theme::{numeric, role},
};
use eframe::egui::{Align2, RichText, Sense, Stroke, StrokeKind, WidgetInfo, WidgetType};

pub(super) fn bands(
    ui: &mut Ui,
    panel: &mut Panel<'_>,
    layout: Layout,
    bands: &[Band; 8],
    selected: &mut Selection,
) {
    let detailed = ui.available_width() >= 388.;
    let dynamic = layout.is_dynamic()
        && panel.scope.len() >= layout.scope.header
        && panel.value(83) >= 0.5
        && choice(panel, layout.solo) == 0;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.;
        let width = (ui.available_width() - 7. * ui.spacing().item_spacing.x) / 8.;
        for (b, &band) in bands.iter().enumerate() {
            let caption = format!(
                "Band {} · {} · {} · {} · {}",
                b + 1,
                SHAPES[band.shape],
                hz_text(band.hz),
                CHANNELS[band.channel],
                if band.on { "On" } else { "Off" }
            );
            let picked = selected.contains(b);
            let main = b == selected.band;
            let response = if detailed {
                let delta = (dynamic && band.on && band.has_gain() && band.mode != 0)
                    .then(|| panel.scope[b])
                    .filter(|db| db.is_finite());
                let response = slot(ui, width, b, band, [picked, main], delta);
                response.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::SelectableLabel,
                        response.enabled(),
                        picked,
                        &caption,
                    )
                });
                response
            } else {
                // EqDeviceBody.cs:429-431, EqBottomDock.cs:165-168
                let color = if !band.on {
                    role("TextDisabled")
                } else if main {
                    role("AccentBright")
                } else {
                    role("TextPrimary")
                };
                let mut cell = egui::Button::selectable(
                    picked,
                    RichText::new((b + 1).to_string())
                        .font(numeric(12.0))
                        .color(color),
                );
                if picked {
                    let [fill, edge] = if main {
                        ["SurfaceRaised", "Accent"].map(role)
                    } else {
                        ["SurfaceHover", "BorderStrong"].map(role)
                    };
                    cell = cell.fill(fill).stroke(Stroke::new(1., edge));
                }
                ui.add(cell)
            }
            .on_hover_text(caption);
            let on = b * layout.stride;
            cv_control(ui, &response, on);
            if response.double_clicked() {
                panel.set(on, f64::from(!band.on));
            }
            if response.clicked() {
                selected.press(
                    b,
                    ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.mac_cmd),
                );
            }
        }
    });
}

fn slot(
    ui: &mut Ui,
    width: f32,
    b: usize,
    band: Band,
    [picked, main]: [bool; 2],
    delta: Option<f32>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 40.), Sense::click());
    // EqBottomDock.cs:149-168
    let fill = if main {
        role("AccentSoft")
    } else if picked || response.hovered() {
        role("SurfaceHover")
    } else if band.on {
        role("SurfaceRaised")
    } else {
        role("SurfaceCard")
    };
    let edge = if main {
        role("Accent")
    } else if picked || band.on {
        role("BorderStrong")
    } else {
        role("BorderDefault")
    };
    let stroke = Stroke::new(1., edge);
    let p = ui.painter().with_clip_rect(rect);
    p.rect(rect, 3., fill, stroke, StrokeKind::Inside);
    let [text, glyph] = if !band.on {
        [role("TextDisabled"); 2]
    } else if main {
        [role("TextStrong"), role("AccentBright")]
    } else {
        [role("TextPrimary"), role("TextSecondary")]
    };
    let center = rect.center();
    let font = numeric(9.);
    let hz = if band.hz < 1_000. {
        format!("{:.0}", band.hz)
    } else {
        format!("{:.1}k", band.hz / 1_000.)
    };
    p.text(
        egui::pos2(center.x, rect.top() + 9.),
        Align2::CENTER_CENTER,
        format!("{}  {hz}", b + 1),
        font.clone(),
        text,
    );
    p.text(
        egui::pos2(center.x, rect.bottom() - 10.),
        Align2::CENTER_CENTER,
        CHANNELS[band.channel],
        font,
        match graph::channel_ink(band.channel, main) {
            Some(ink) if band.on => ink,
            Some(ink) => ink.gamma_multiply_u8(0xA8),
            None if !band.on => role("TextDisabled"),
            None if main => role("TextSecondary"),
            None => role("TextTertiary"),
        },
    );
    let line = match band.shape {
        0 => [3., 3., 0., 0., 0.],
        1 => [-2., -2., 0., 1., 1.],
        2 => [1., 1., -2., 1., 1.],
        3 => [0., 0., 3., 0., 0.],
        4 => [1., 1., 0., -2., -2.],
        5 => [0., 0., 0., 3., 3.],
        6 => [3., 0., 0., 0., 3.],
        7 => [2., 2., 0., -2., -2.],
        8 => [2., 1., 0., -1., -2.],
        _ => [0.; 5],
    };
    let mut point = center + egui::vec2(-8., line[0]);
    for y in &line[1..] {
        let next = egui::pos2(point.x + 4., center.y + y);
        p.line_segment([point, next], Stroke::new(1., glyph));
        point = next;
    }
    if let Some(db) = delta {
        let span = (db.abs() / band.range.abs().max(0.1) as f32).min(1.) * (rect.width() - 4.);
        if span > 0. {
            let left = rect.left() + 2.;
            let tone = if db > 0. {
                role("TextSecondary")
            } else {
                role("TextTertiary")
            };
            p.hline(
                left..=left + span,
                rect.bottom() - 2.,
                Stroke::new(2., tone),
            );
        }
    }
    response
}
